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

A decorator is resolved the same way. A route declared with
`@router.get(...)` on a `router` imported from another module gets that
router's prefix and every mount above it (#201).

The application is a `FastAPI()` built from `from fastapi import FastAPI`, or
a `fastapi.FastAPI()` after `import fastapi`, at module scope or inside a
factory function such as `create_app()` (#189). Only the application is read
inside a function: a router built there is not declared, so a mount through it
refuses.

## What refuses

| Outcome | When |
|---|---|
| `Unresolved` | a `prefix=` is present but not a string literal |
| `Unresolved` | a `prefix=` at the inclusion site is not a literal |
| `Unresolved` | the inclusion chain cycles, or is deeper than twelve |
| `Ambiguous` | a router is mounted in more than one parent |
| `Unresolved` | the router is included by a parent this analysis cannot identify — a name bound to something other than a router, an object attribute such as `self.app`, a call such as `get_app()` |
| `Unresolved` | the included name is not built by a router constructor |
| `Unresolved` | some `include_router` names a child this analysis cannot identify (a loop variable, a function-local name, a submodule attribute such as `routers.items.router` after `from app import routers`), and this router is mounted nowhere it can see; the application itself is exempt. The refusal is project-wide: one such inclusion refuses every unmounted router |
| `Unresolved` | the included name's import matches more than one project file, and this router, mounted nowhere else that can be seen, is one it may mean. Where the inclusion adds nothing to the path (no `prefix`, on a parent served at the root) the router keeps its own prefix |
| `Unresolved` | a decorator's receiver is imported from a module name that matches more than one project file, and a router it may mean is served under a prefix or an unknown one |
| — | the receiver names no router this project declares |

An `include_router` call is never dropped because one of its names cannot be
identified. Dropping it left the child looking like a router mounted nowhere,
so its routes were matched, with a strong edge, at a path the application does
not serve (#189). A child imported from a package the project does not contain
serves no route Cartograph observes and refuses nothing.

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

Prefixes contributed by a framework at startup through anything other than
`include_router`, including a sub-application mounted with `app.mount()`.
Onyx's `include_router_with_global_prefix_prepended` is a
project-local helper, and its global prefix is not composed. Deployment-time
rewriting, such as a Next.js `rewrites()` mapping `/api/*` onto a backend, is a
different mechanism again.
