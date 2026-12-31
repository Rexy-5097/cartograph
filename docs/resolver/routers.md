# Router prefix composition

```text
@pools_router.post("")                        the decorator states ""
pools_router = AirflowRouter(prefix="/pools")
public_router = AirflowRouter(prefix="/api/v2")
public_router.include_router(authenticated_router)
authenticated_router.include_router(pools_router)
                                              ─► POST /api/v2/pools
```

Added by the M07 remediation. A route's served path is not the path its
decorator states, and comparing a frontend's `/api/v2/pools` against a
decorator's `""` compares a served path to a fragment.

## What composes

A declaration `X = <Something>Router(prefix="/p")` and a mounting
`parent.include_router(child, prefix="/q")`. **Any constructor whose name ends
in `Router` counts**, because projects subclass it — Airflow declares every
route on `AirflowRouter`, and requiring the literal `APIRouter` finds none of
them.

Names at an inclusion site are resolved through the project's imports, so a
router declared in one module and mounted in another composes correctly. A
child may be named directly, through `from package import module` or
`import package.module as alias` (`items.router`), or by its full dotted path
after `import package.module`.

The module may be a package that only hands the router on. After `from .views
import router` in `items/__init__.py`, `items.router` is the router
`items/views.py` declares (#250). The re-export may rename the router, be a
star import, assign it (`router = views.router`) or pass through several
packages.

`from app.routers import users` takes what `app/routers/__init__.py` binds
`users` to, and the submodule `users.py` only when it binds nothing else
(#286). After `from . import admin as users` there, `users.router` is the router
of `admin.py`. A binding that is not one import of a module (`users, other =
make()`, a function, a router) makes the mount one of an unidentified child. A
literal is no binding here, in the package or in the file of the mount: after
`except ImportError: users = None`, `users.router` can only be the import's.

A decorator is resolved the same way. A route declared with
`@router.get(...)` on a `router` imported from another module gets that
router's prefix and every mount above it (#201).

The application is a `FastAPI()` built from `from fastapi import FastAPI`, or
a `fastapi.FastAPI()` after `import fastapi`, at module scope or inside a
factory function such as `create_app()` (#189).

A router built inside a function composes like one built at module scope
(#251): in a factory, a method or a nested function, synchronous or `async`,
under an `if`, or stored on the instance (`self.router = APIRouter(...)`). A
name is read where it is used, so two functions may each build a router called
`r`. A router is also followed out of the helper that returns it:
`app.include_router(get_router())`, or `users = get_router()` first, mounts the
router `get_router` builds. The helper must be an undecorated module-level
function that is not `async`, and every `return` in it must return the same
thing. The router an instance holds is followed when the class that assigns it
is the one called: `app.include_router(ItemController().router)`, or
`items = ItemController()` first. Mounting two instances is `Ambiguous`.

A route on a function's parameter is served where the argument is. After `def
register(router): @router.get("/health")`, `register(app.router)` serves
`/health` and `register(api)` serves it under `api`'s prefix and mounts; with
both calls the one decorator serves two paths, one for each distinct prefix.
Calls from other modules, keyword arguments, a parameter handed on to another
function, a function nested in a factory and a method (`Users().add(api)`,
`self.add(api)`) are followed. Every call must be read, and pass a router or
application whose prefix is known. Otherwise the route is `Unresolved`: also
when no call is seen, when the function is decorated or `async`, when it binds
the parameter again, and when it is used as a value (`HOOKS = [register]`),
since something else may then call it. A call in a test does not count for a
function outside the tests.

`app.router`, an application's own router, is the application.

A `register_blueprint` follows Flask's rules instead: see
[Flask blueprints](#flask-blueprints). So does a namespace added to a
flask-restx `Api`: see [flask-restx](#flask-restx).

A parent that is a parameter or a variable this analysis cannot follow is
still taken as the application when the same file builds a `FastAPI()` under
that name: `def register(app)` beside `app = FastAPI()`. An application has no
prefix, so which one it is changes no path.

## What refuses

| Outcome | When |
|---|---|
| `Unresolved` | a `prefix=`, on the router or at the inclusion site, is none of these: a string literal, [a constant that the code proves](#a-prefix-that-is-not-a-string-literal), [a default that the code states](#a-prefix-that-is-a-default). Or a `**options` argument may carry one |
| `Unresolved` | the router is built twice under one name with different prefixes, or is built in a function that also binds its name to something else |
| `Unresolved` | the router is built in a function, or stored on `self`, and mounted nowhere this analysis can see |
| `Unresolved` | the route is on something known to be a router but not which: a helper's result, a parameter annotated as a router whose calls do not settle it, or a function-local name, an attribute or an import that cannot be followed and is called `router` or `*_router`. A Flask blueprint counts as one, and so do the names `bp`, `*_bp` and `*blueprint`. So does a flask-restx namespace, by the names `ns`, `*_ns` and `*namespace`, at module scope too. An instance of another library's class, such as aiohttp's `RouteTableDef`, does not |
| `Unresolved` | the inclusion chain cycles, or is deeper than twelve |
| `Ambiguous` | a router is mounted more than once, or the helper that builds it is called for more than one mount |
| `Unresolved` | the router is included by a parent this analysis cannot identify — a name bound to something other than a router, an object attribute such as `self.app`, a call such as `get_app()` |
| `Unresolved` | the included name is not built by a router constructor |
| `Unresolved` | some `include_router` names a child this analysis cannot identify (a loop variable, a parameter, a subscript, a re-export that cannot be followed, a submodule attribute such as `routers.items.router` after `from app import routers`), and this router is mounted nowhere it can see; the application itself is exempt. The refusal is project-wide: one such inclusion refuses every unmounted router |
| `Unresolved` | the included name is reached through an import that matches more than one project file, with [nothing to decide between them](imports.md#what-resolves), or only one in another tree that the import cannot mean, and this router, mounted nowhere else that can be seen, is one it may mean, directly, re-exported or as a helper's result. Where the inclusion adds nothing to the path (no `prefix`, on a parent served at the root) a router built at module scope keeps its own prefix. Other routers are unaffected |
| `Unresolved` | a decorator's receiver is reached through such an import, and a router it may mean is served under a prefix or an unknown one, or is a helper's result. An application has no prefix, so a route on one keeps its path |
| — | the receiver names no router this project declares |

An `include_router` call is never dropped because one of its names cannot be
identified. Dropping it left the child looking like a router mounted nowhere,
so its routes were matched, with a strong edge, at a path the application does
not serve (#189). A child imported from a package the project does not contain
serves no route Cartograph observes and refuses nothing, and neither does one
returned by a library's method, such as `fastapi_users.get_auth_router(...)`,
inline or through a variable.

A project router handed to a call whose result is included, or to the
constructor of another router, is mounted by code this analysis does not read:
`versioned(items.router)`, `VersionedRouter(items.router)`. It is `Unresolved`,
or `Ambiguous` when it is also mounted directly; other routers are unaffected.
The router is seen where the arguments name it, or where the assignment of a
variable they name does (`ROUTERS = [items.router]`, then `merge(ROUTERS)`). A
list filled later, by `ROUTERS.append(items.router)`, is not followed, so that
router is still taken for one mounted nowhere.

A sub-application is mounted with `app.mount("/api/v1", sub)` (#343). It
composes as an inclusion does, whether `sub` is a name, an attribute of a
module (`v1.app`) or what a function of the project returns (`create_v1()`):
its routes, and those of the routers included in it, are served under
`/api/v1` and not at their own path. One mounted at two paths, at a path that
is not written out, or on a parent that cannot be identified is refused as a
router is. Mounted at `"/"` or `""` on such a parent (`Starlette()`, a
parameter), it stays at its own path, unless it is mounted elsewhere too or that
parent is itself mounted in the same file. Anything else that is mounted, such as `StaticFiles(...)` or
`make_asgi_app()`, is no application of the project and changes nothing.

Known limit: an application that also runs on its own, in a deployment beside the
one that mounts it, is taken to be served under the mount path alone. A request to
its own path (`/orders` of a `v1` mounted at `/api/v1`) is then not linked.

An unresolved or ambiguous mount can appear as a candidate for review.
It cannot produce an edge.

The resolver recognises an imported `FastAPI` application and a router on a
directly imported submodule.
A mount on a test path is ignored when resolving a non-test router.
The [Django URL-conf rules](urlconf.md) also guard unconfirmed mounts.

A trailing slash survives composition, because M03 keeps `/items` and `/items/`
distinct: `@router.post("")` under `/pools` serves `/pools`, and
`@router.get("/")` serves `/pools/`.

## A prefix that is not a string literal

```text
API = "/api"                                  app/config.py
V1 = f"{API}/v1"
app.include_router(orders, prefix=config.V1)  ─► /api/v1/orders
```

A constant that the code proves counts as the text it holds (#328). It may stand
wherever a prefix does: in `APIRouter(prefix=)`, `include_router(prefix=)`,
`app.mount(path)`, a blueprint's `url_prefix=` and that of `register_blueprint`,
the prefix and the paths of flask-restx, and the prefix of django-ninja's
`add_router`. In Django's own `path(PREFIX, include(...))` it is not read.

| Read | Example |
|---|---|
| a variable of the module, or of the function around the mount, that one statement binds | `PREFIX`, `PREFIX: Final = "/api"` |
| one that is imported, handed on by another module, or named through its module | `config.PREFIX` |
| the value of an enumeration's member | `Prefix.API.value`, and `Prefix.API` when the class derives from `str` too or is a `StrEnum` |
| f-strings, `+` and literals side by side of any of these | `f"{API}/orders"`, `API + "/orders"` |

Everything else is refused, and the reason names what was not known. So is a name
that something may give another value:

- a second assignment, `+=`, `global`, a loop or a `with` that binds it;
- an assignment or an import under an `if` or a `try`;
- a star import after it that may bring the name, or one that is the only place it can
  come from;
- any of these in a module that imports the name and hands it on, as a package's
  `__init__.py` does. There a star import may be what brings it;
- `config.PREFIX = "/v2"` or `setattr(config, "PREFIX", ...)` in another file that
  is no test;
- an import that matches more than one file of the project.

In an f-string a member of a `(str, Enum)` class writes its name and not its value,
so `f"{Prefix.API}/orders"` is refused there. A call, `.rstrip("/")`, `%`,
`.format(...)`, a subscript and a format like `{API!r}` are not read.

## A prefix that is a default

```text
class Settings(BaseSettings):                 app/core/config.py
    API_V1_STR: str = "/api/v1"
settings = Settings()
app.include_router(api, prefix=settings.API_V1_STR)
                                              ─► /api/v1/..., if the default holds
```

The environment may give the setting another value. Cartograph reads neither the
environment nor an env file, so it cannot know. It takes the default that the code
states, and says so everywhere
([ADR-0026](../adr/ADR-0026-a-stated-default-is-linked-at-lower-confidence.md)): the
link has half the confidence it would have, is never `exact`, and its evidence ends
with `the prefix "/api/v1" is the default of settings.API_V1_STR in
app/core/config.py:18, which the environment may change`. A route whose prefix is
proved is never passed over for it: see
[matching](matching.md#classification-and-acceptance).

| Read | Example |
|---|---|
| a field of an object made once in a module, in the function around the mount, or in place | `settings.API`, `config.settings.API`, `Settings().API` |
| an object that a function of the project returns, with `lru_cache` or `cache` or without a decorator | `get_settings().API`, `settings = get_settings()` |
| an attribute of a class itself, of a dataclass, and of a `types.SimpleNamespace` | `Config.API` |
| an object in an object | `settings.api.V1` |
| the value the object is given where it is made | `Settings(API="/v2")` |
| an environment variable that the code gives a default, in the call, in a variable or in a field | `os.getenv("API", "/api")`, `os.environ.get("API") or "/api"` |

The default is that of the nearest class that states one: a literal, a constant,
`Field("/x")` or `Field(default="/x")`. It must be empty or start with one `/`.

**Refused, and shown as a candidate under that path**, when the code itself may give
the setting another value:

- it is set somewhere in the application, `settings.API = "/v2"` or `setattr`, on that
  object, its class, or something that cannot be told apart from it. What a test does
  is not counted, and neither is a setting of the same name in a class that is known
  to be another;
- the application sets the environment variable, `os.environ["API"] = "/v2"` or
  `os.environ.setdefault("API", "/v2")`. For a field that is any variable of its name,
  in capitals or not, with or without a prefix that ends in `_`;
- a validator is on the field or on all fields, or a validator of the whole model or a
  constructor sets it or names it. One that sets other fields only does not matter;
- its type may change the value: anything but `str`, an optional one, or a `Literal`;
- it has an alias and is given a value where the object is made.

**Refused** otherwise, among others: a field with no default; a property or a computed
field; a class with a base, a decorator or a metaclass that is not read; two classes
above it that both state the field; an object or a class chosen by an `if`; a function
with two `return`s or with parameters it is called with; `Settings(**options)`;
`os.environ["API"]`.

In the text of `match` the line below such a candidate says what may change it.

Not seen: a value set through `settings.__dict__`, `vars(settings)` or
`settings.model_copy(update=...)`; an environment variable set by
`os.environ.update(...)`, `os.putenv` or a name that is not written out, and one that
a field reads by an alias.

A `setattr(row, name, value)` whose name is not written out counts when `row` is known
to be the settings or cannot be told by its name. It does not count when `row` is a
parameter, or what a call gives that is not read, such as `session.get(Hero, id)`:
nearly every application updates its rows in such a loop. So settings that come from a
function that is not read, `load(environment)`, may be changed in a loop unseen.

pydantic was at hand when this was written, `pydantic-settings`, FastAPI, Flask-RESTX
and django-ninja were not. That the environment comes before a default, and a value
given to the constructor before the environment, is as documented by
`pydantic-settings` and not checked against it.

## Flask blueprints

```text
api = Blueprint("api", __name__, url_prefix="/api")
auth = Blueprint("auth", __name__, url_prefix="/auth")
@auth.route("/login")                         the decorator states "/login"
api.register_blueprint(auth)
app.register_blueprint(api, url_prefix="/v2")
                                              ─► /v2/auth/login
```

A blueprint is a router, and `register_blueprint` mounts it (#285). Names are
followed as they are for a router, and the refusals above hold, with these
differences:

- **The registration's `url_prefix` replaces the blueprint's own.** `FastAPI`
  joins the two. `url_prefix=None` is the same as none, and an empty string
  replaces.
- **Nested blueprints are joined with a single slash**, whatever slashes the
  two prefixes have.
- **Any class whose name ends in `Blueprint` counts**, by whatever name it is
  imported: Flask's, Quart's, flask-smorest's `Blueprint`, a project's own
  `ApiBlueprint`. One of the project's that has or inherits an `__init__` of the
  project's may set a prefix there, so it is `Unresolved` unless the
  registration states one. Sanic's blueprints follow other rules and are not
  read.
- **What registers it is taken for the application** when it is one, when it is
  an object of a library's class that is not a blueprint's (flask-smorest's
  `Api`) or of a project class derived from `Flask`, or when nothing says what
  it is and it is named as one: `app`, `self.app`, `current_app`,
  `create_app()`, `server`. Registering is nearly always done in
  a function that is handed the application. Where the function's calls are
  read and pass a blueprint, that is the parent. Any other parent is
  `Unresolved`.
- **Registered several times at the same prefix**, by two application
  factories, it is served there. At different prefixes it is `Ambiguous`.
- **A registration of something unidentified** (a loop variable) refuses the
  blueprints not seen registered only when it states a `url_prefix`, or is on
  another blueprint. `for bp in blueprints: app.register_blueprint(bp)` leaves
  each at its own prefix. The loop's `bp` is not a `bp` the module declares.

A blueprint no registration is seen for is taken to be served at its own
prefix, one built in a function too. Not read, so that the route stays at the blueprint's own prefix: one
set later (`bp.url_prefix = "/x"`), and a registration made through a value
(`partial(app.register_blueprint, url_prefix="/x")`).

## flask-restx

```text
api = Api(blueprint, prefix="/v1")
users = Namespace("users")                    its own path is "/users"
api.add_namespace(users, path="/people")      this one replaces it
@users.route("/me")
class Me(Resource):
    def get(self): ...
app.register_blueprint(blueprint, url_prefix="/api")
                                              ─► GET /api/v1/people/me
```

An `Api` and a `Namespace` are routers too (#326), of flask-restx and of
flask-restplus, its former name. The rules below are the library's as they are
known from its source. They were not checked against a running copy; what Flask
makes of the resulting URLs was.

- **A route is served at** the blueprint's prefix, the `Api`'s `prefix`, the
  namespace's path and the URL in the decorator, one after the other. Several
  slashes together count as one.
- **A namespace's path** is the one stated in `add_namespace`, else its own
  `path`, else `/` and its name. An empty one counts as not stated. `path="/"`
  adds nothing. `api.namespace("users")` makes a namespace and adds it.
- **An `Api` is made on** an application or a blueprint, by `Api(app)` or by
  `api.init_app(app)`. Which one is found as for `register_blueprint`. An `Api`
  that is never seen to be given one is taken to be on an application. One that
  is given something that cannot be identified is refused: `init_app(service)`,
  where `service` is a parameter and no call that passes it is read.
- **A decorator on a class may state several URLs**, `@ns.route("/me", "/self")`,
  each a route. `@ns.route("")` is served at the namespace's path. This is read
  in files that import the library.
- **A class of the project derived from `Api` or `Namespace`** counts, when its
  name ends in `Api`, `API` or `Namespace`, or when it is used in the file that
  declares it. What another class of the kind builds is refused. One that
  defines `__init__`, or another member that decides the path, may set a prefix
  there.
- **A namespace held by a class** is followed: `api = UserDto.api` after
  `class UserDto: api = Namespace("user")`.

A route is `Unresolved` when a prefix or a path that counts is not known, or may be
in `**options`; when what the `Api` is made on, or what the
namespace is added to, is not identified; when its namespace is added nowhere
that can be seen; and when one name is given to two namespaces with different
paths in one file. A namespace added at two different paths is `Ambiguous`.

**Methods.** A resource serves the methods it defines functions for, `def get`,
`def post`, unless the decorator states `methods=`. They are known only when
`Resource` is the class's one base and everything else in its body is a plain
definition or assignment. With a base of the project, a mixin, `post = get` or a
function under an `if`, they are not known, and the route may answer any.
Flask also answers `HEAD` and `OPTIONS` where there is a `get`; neither is
listed, as for `methods=["GET"]`.

Not read:

- `for ns in namespaces: api.add_namespace(ns)`. The namespaces are refused, one
  with `path="/"` too.
- A namespace that a helper returns, `ns = make_ns()`: routes added to `ns`
  are refused.
- `api.add_resource(Me, "/me")`, which declares no route here, as in
  flask-restful.
- `app.register_blueprint(api.blueprint)`, which is the registration of a
  blueprint that is not identified.
- A prefix that is set later, `api.prefix = "/v1"`: the route stays at the one
  the `Api` was built with.
- The order of the statements. The library leaves out the `Api`'s prefix for a
  route that is added after its blueprint is registered.

## django-ninja

```text
router = Router()
@router.get("/{event_id}")                    events/api.py
api = NinjaAPI()
api.add_router("/events", router)             project/api.py
path("api/", api.urls)                        project/urls.py
                                              ─► /api/events/{event_id}
```

The `path(...)` entry is a mount, not a route, and the routes of the API are
served under it (#262). Its own prefix is the one the [URL conf](urlconf.md)
gives an entry there, every `include(...)` above it included. The API is any
object built by `NinjaAPI`, by django-ninja-extra's `NinjaExtraAPI` or by a class
whose name ends in `NinjaAPI`.

`add_router` takes a router by name, as an attribute, or as an import path,
`"events.api.router"`. Its prefix and those of the routers around it are joined
with single slashes. It is read only when what it is called on, or the router it
is given, is django-ninja's.

An API or a router is not served until it is mounted, so the refusals are
stricter than for `FastAPI`. A route is `Unresolved` when no URL conf is seen to
mount its API, when its router is added to nothing that can be seen, when a
prefix is not known, and when the mount's pattern does not end in a slash:
Django would then run `api` and `users` into `apiusers`. An API mounted, or a
router added, at two different paths is `Ambiguous`.

Not read: django-ninja-extra's class-based controllers
(`register_controllers`); an API built by a class with another name, by a
function (`api = make_api()`) or in a conditional expression, whose mount is still
recorded as a route and whose routes are matched with no prefix; and a mount
through a variable, `api_urls = api.urls` then `path("api/", api_urls)`, whose
routes are refused.

## What is out of scope

The `dependencies=` of a router, an inclusion or an application take no part in a
path. They are followed along the same mounts, as
[Python helper calls](python-calls.md#fastapi-dependencies) says.

A route is declared by a decorator, by `FastAPI`'s `add_api_route` or by
Flask's `add_url_rule` (#323), and each is served where its router is. The
handler given to a call is a reference and is followed as in a
[URL conf](urlconf.md#where-the-handler-is-declared); `self.read_me` is the method of the
class around the call, and `index` the function of that name that the function
around the call defines above it (#301). Starlette's `add_route` and `Route(...)` lists, and
aiohttp's `add_get`, are not read, and neither is `api.add_resource(Me, "/me")`
of flask-restx and flask-restful.

A route on a parameter that is neither annotated as a router nor named like
one is taken for a route on the application when the function's calls are not
all read: `def register(app)` with `@app.get("/me")` serves `/me`. It is
refused if one that is read passes a router served under a prefix or an unknown
one.

Prefixes contributed by a framework at startup through anything other than
`include_router`, `register_blueprint` and `mount`. A `Mount(...)` in a list of
routes, and an application mounted inside a wrapper,
`app.mount("/v1", WSGIMiddleware(flask_app))`, are not followed: the routes of
such an application are matched at its own path.
Onyx's `include_router_with_global_prefix_prepended` is a
project-local helper, and its global prefix is not composed. Deployment-time
rewriting, such as a Next.js `rewrites()` mapping `/api/*` onto a backend, is a
different mechanism again. It is read only to tell whether a
[Next.js route file](matching.md#requests-that-the-front-end-answers) gets a
request first.
