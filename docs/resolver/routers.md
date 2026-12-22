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

A parent that is a parameter or a variable this analysis cannot follow is
still taken as the application when the same file builds a `FastAPI()` under
that name: `def register(app)` beside `app = FastAPI()`. An application has no
prefix, so which one it is changes no path.

## What refuses

| Outcome | When |
|---|---|
| `Unresolved` | a `prefix=` is present but not a string literal, or a `**options` argument may carry one |
| `Unresolved` | a `prefix=` at the inclusion site is not a literal, or a `**options` argument may carry one |
| `Unresolved` | the router is built twice under one name with different prefixes, or is built in a function that also binds its name to something else |
| `Unresolved` | the router is built in a function, or stored on `self`, and mounted nowhere this analysis can see |
| `Unresolved` | the route is on something known to be a router but not which: a helper's result, a parameter annotated as a router whose calls do not settle it, or a function-local name, an attribute or an import that cannot be followed and is called `router` or `*_router`. An instance of another library's class, such as a Flask `Blueprint` or aiohttp's `RouteTableDef`, is not one |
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

This closes the wrong-path class for `include_router` only. A sub-application
mounted with `app.mount("/api/v1", sub)` is not followed: a router included in
`sub` is still matched at `sub`'s own path, without the `/api/v1` mount (see
[What is out of scope](#what-is-out-of-scope)).

An unresolved or ambiguous mount can appear as a candidate for review.
It cannot produce an edge. For a simple attribute on a settings instance,
Cartograph can show the path under a literal class default. The application
may override that value. The candidate remains marked with
`mount_prefix_unresolved` and the engine never reads environment values.

The resolver recognises an imported `FastAPI` application, a literal
`include_router` prefix and a router on a directly imported submodule.
A mount on a test path is ignored when resolving a non-test router.
The [Django URL-conf rules](urlconf.md) also guard unconfirmed mounts.

A trailing slash survives composition, because M03 keeps `/items` and `/items/`
distinct: `@router.post("")` under `/pools` serves `/pools`, and
`@router.get("/")` serves `/pools/`.

## What is out of scope

Only decorators declare a route. One added by a call, such as
`router.add_api_route("/me", read_me)`, is not read and matches nothing.

Flask blueprints are not composed. The `url_prefix` of a `Blueprint` or of
`register_blueprint` is not read, so a blueprint's route is matched at the path
in its decorator.

A route on a parameter that is neither annotated as a router nor named like
one is taken for a route on the application when the function's calls are not
all read: `def register(app)` with `@app.get("/me")` serves `/me`. It is
refused if one that is read passes a router served under a prefix or an unknown
one.

Prefixes contributed by a framework at startup through anything other than
`include_router`, including a sub-application mounted with `app.mount()`.
Onyx's `include_router_with_global_prefix_prepended` is a
project-local helper, and its global prefix is not composed. Deployment-time
rewriting, such as a Next.js `rewrites()` mapping `/api/*` onto a backend, is a
different mechanism again.
