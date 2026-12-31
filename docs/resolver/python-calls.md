# Python helper calls

```text
orders_view  ──Call──►  load_orders  ──OrmAccess──►  Order  ──Queries──►  orders
 (views.py)             (helpers.py)                (models.py)
```

Added for issue #163. A Django or FastAPI view rarely queries a model itself:
it calls a helper, a service or a selector that does. Before this, the graph
held no `Call` edge between Python functions, so `cartograph blast` on a table
missed every view behind a helper, and `cartograph trace` from such a view
found no node at all.

The helper stays on the path as a node, for the reason a client wrapper does
([client tracing](client-tracing.md), ADR-0012): each hop is a line a reader
can open and check.

## What resolves

A call made inside a function or method, to a **module-level `def`**:

| Written at the call | Resolved to |
|---|---|
| `load_orders()`, with `def load_orders` in the same file | that function |
| `load_orders()`, after `from app.helpers import load_orders` or `from .helpers import load_orders` (an alias too) | the function in `app/helpers.py` |
| the same, where `app/services/__init__.py` re-exports it | the function where it is declared |
| `h.load_orders()`, after `import app.helpers as h` | the function in `app/helpers.py` |
| `helpers.load_orders()`, after `from app import helpers` | the function in `app/helpers.py` |
| `app.helpers.load_orders()`, after `import app.helpers` | the function in `app/helpers.py` |

Names are resolved through the file's own bindings, by the same
[import resolution](imports.md) the ORM resolver uses for model names and the
URL-conf resolver uses for `views.f` ([urlconf.md](urlconf.md)). A dotted module
path must match exactly one analysed file. The caller is the function or method
the call is written in, which is the node an ORM access in that function
starts from.

A caller has its full name, `OrderView.get`, so two methods named `get` in one
file are two nodes
([ADR-0025](../adr/ADR-0025-a-declaration-is-named-by-what-contains-it.md)).

Edges carry provenance `static-import-resolution`, like the `TypeScript` call
edges, and are cited at the call site.

**Only calls that reach an ORM access become edges**, for at most four call
hops from the access. This is not a general call graph, for the same reason the
client trace is not one: every function calling every other would bury the few
paths that end at a table.

## What refuses

Resolution is by binding, never by name. A call is refused when the name may
not mean the helper:

- **It is shadowed where the call is made**: a parameter, an assignment, a
  loop, `with` or `except` target, or a nested `def` or `class` in a function
  around the call (the function-local binding model of issue #167); a `lambda`
  parameter or a comprehension target around the call; a module-scope
  rebinding, or a `global` one in another function; or an import of the name
  inside another function, which binds nothing where the call is. A call to
  that name is refused unless every one of the name's imports inside
  functions sits in a function around the call, or the call sees an import of
  its own — at module scope or in a function around it — and every import of
  the name binds the same target (#204). So the same helper imported in two
  views, or imported at module scope and again in one function, is followed
  from each. Two imports binding the name to different modules, or to one
  module by different forms (`from app import helpers` and `import app.helpers
  as helpers`), refuse it. `import a.x` and `import a.y` both bind the package
  `a`, but `a.y.g()` is followed only if the call sees `import a.y` itself. An
  import in a class body is an attribute of the class and binds nothing for
  its methods.
- **It is declared twice.** Which of two a call reaches depends on what ran, so
  a callee is refused when its module binds the name more than once: by a second
  `def`, a variable, a class, an import, or a nested `def` under `global`. A
  method or any other nested function of the name does not bind it in the module,
  and does not refuse it (#301).
- **It is decorated.** The name is bound to what the decorator returns, which
  is not read here, so `@lru_cache` and `@login_required` alike stop the chain.
- **The package binds the name itself.** `from app import client` takes the
  attribute `client` of the package if `app/__init__.py` gives it one, and
  that object is not the submodule `app/client.py`, so `client.load()` is
  refused (#252). Any binding of the package's own scope counts: an
  assignment, a tuple, `for`, `with`, `except`, `case` or `:=` target, a
  `def`, a `global` in a function, or an import of something else
  (`from .base import client`). A star import counts when the module it names
  binds the name and its `__all__`, if it is one literal list, holds it. What
  only a type checker sees binds nothing (`client: Client` without a value, an import under
  `if TYPE_CHECKING:`), nor does an import inside a function, nor the package
  importing the submodule itself, `from . import client`. Where several
  packages of the project match `app` and the importing file's place does not
  say which is meant ([import resolution](imports.md)), one that binds `client`
  is enough to refuse. Where it does say, that package alone decides, and if it
  has no `client` either, a module `app/client.py` in another service's tree is
  not taken for it.

  A star import from outside the project, in the package or in a module it
  star-imports, could bind any name, and nothing here shows whether it does.
  When it is the only thing that could, the submodule is taken and the edge's
  evidence states it: ``assumes `from decimal import *` in app/__init__.py
  (outside the project) does not define `client` ``.
- **A star import** is in the calling or the declaring file: it may rebind
  any name. A star re-export between them, in the package the helper is
  imported from (`services/__init__.py: from .orders import *`, then
  `load_orders()` or `services.load_orders()`), is followed
  under the rules of [import resolution](imports.md) (#190), and refuses the
  call when it cannot be.

And these are never resolved:

- **Methods.** `self.helper()` and `obj.method()` need the receiver's type,
  which this analysis does not infer. The `TypeScript` trace does not resolve
  `this.x()` either.
- **Classes.** `Order()` constructs an object; a model's construction is
  already an `OrmAccess` from the ORM resolver.
- **Deferred calls.** A call in a `lambda` body or a generator expression
  runs only if the function's caller invokes the lambda or iterates the
  generator, so the function itself does not make it. A generator's first
  iterable runs at once and counts, as do list, set and dict comprehensions.
- Builtins, third-party modules, `getattr(...)` and any other computed callee,
  a module path that matches several files, and a call at module scope or
  directly in a class body, which no function makes.

## FastAPI dependencies

```text
read_order  ──Call──►  current_order  ──OrmAccess──►  Order  ──Queries──►  orders
```

FastAPI calls what `Depends(…)` names before it calls the endpoint, and no line
of the project makes that call. Before issue #318 the chain stopped at the
handler, and `cartograph blast get_current_user` said that nothing uses it.

An endpoint now has a `Call` edge to each of its dependencies, and a dependency
to its own. The evidence is the parameter or the `dependencies=` list that names
it, and says what was followed:

```text
FastAPI calls get_current_user for `user` of read_items, through `CurrentUser` at
app/deps.py:36, declared at app/deps.py:20, which uses a model through the ORM
```

As with written calls, only what reaches an ORM access in four steps is drawn. A
dependency that only checks a header has no edge.

### Where a dependency is stated

| Written | Followed |
|---|---|
| `user=Depends(f)`, `Security(f)`, also as `fastapi.Depends` or under another name | yes |
| `user: Annotated[User, Depends(f)]`; the last thing of FastAPI's in it counts | yes |
| `user: CurrentUser`, a name for such an annotation, here or in another module, also with `type CurrentUser = …` | yes, up to eight names |
| `user=NEEDS_USER`, a name for a `Depends(…)` | yes |
| `filter: Filter = Depends()`, `Annotated[Filter, Depends()]` | the class that is the type |
| `dependencies=[…]` of a route, `add_api_route`, a router, `include_router` or `FastAPI`; lists joined with `+` or `*`, or under a name | yes |

The endpoint is a function under a route decorator, a websocket's too, or one
given to `add_api_route` or `add_api_websocket_route`. **Any other function with a
`Depends(…)` in its signature is left alone**: when it is called directly, it gets
the `Depends` object and not the value. For the same reason `helper()` in an
endpoint does not lead to what `helper` depends on. The four steps are counted
apart for the two, so no edge of a written call comes or goes because of a
dependency.

A list on a router holds for all of its endpoints. What an inclusion or an
application adds holds when every place that mounts the router is known, and then
only what all of them add: a router that is included once with a list and once
without has one path that skips it. An application mounted in another answers for
itself. An inclusion in a test file does not count.

An `include_router` whose router cannot be identified, as in `for r in ROUTERS:
app.include_router(r)`, may mount any router once more. It does not remove the edges,
because most such loops hold other routers. Where it would add a path without the
list, the edge says ``assumes the `include_router` at app/main.py:7 does not mount
the router without them``. A router's own list needs no such note, nor does the list
of an application that the unidentified router is put on too.

### What it leads to

| `Depends(…)` is given | The function that runs |
|---|---|
| a function of a module | that function |
| a class | its `__init__`, its own or an inherited one of the project |
| `checker`, where `checker = Checker(…)`, or `Checker(…)` itself | `Checker.__call__` |
| `service.load`, `Service.load` for a static or class method | the method |
| `require_role("admin")` | the function that `require_role` defines and always returns |

### What refuses

A name that may mean something else refuses, as for a written call: it is bound
twice, by a star import, in a `try` in two ways, or under `if TYPE_CHECKING:`.
Beyond that:

- **A dependency that is decorated**, other than by a route, `@staticmethod` or
  `@classmethod`.
- **A class whose call is not plain**: one with a metaclass, a `__new__`, or a
  base outside the project that comes before the method.
- **A factory** that may return something else, or returns `wrap(inner)`.
- **A dependency that the application replaces**: `app.dependency_overrides[f] = g`
  outside the tests removes the edges to `f`. `g` gets none. Where the key cannot
  be read, the edges stay and each says ``assumes `dependency_overrides` at
  main.py:7 does not replace it``. What a test replaces changes nothing.
- **An endpoint under other decorators** keeps its edges, and they say
  ``assumes `@limit` keeps the function's parameters``.

### What is not followed

- `functools.partial(f, …)`, a `lambda`, an attribute of an instance, and any other
  computed value given to `Depends`.
- An annotation in quotes, `Optional[CurrentUser]` or `CurrentUser | None` where
  the marker is inside: FastAPI reads the outermost `Annotated` only.
- `Depends` in a library that builds on FastAPI, unless the project imports it from
  FastAPI.
- A list that a function returns or that is changed later with `append`.
- Endpoints made by a library, by `add_route` or `Route(…)`, and a class whose
  routes a library reads, as `fastapi-utils` does.
- A decorator `@registry.get(NAME)` whose argument is a name is taken for a route
  when the signature of its function states a dependency.
- The graph does not say how a function was entered. Where one function is both a
  dependency and called directly, a path that enters by the call goes on to its
  dependencies, although they do not run then.

FastAPI was not at hand to run when this was written. Its rules here (which marker
counts, what an override replaces, which lists hold for a mounted application and
for a websocket) are from its documented behaviour and are not tested against it.
Lists on a router hold for websockets only in later releases of FastAPI, and are
always followed here.

## Known limits

- A helper that reaches a model only through a method — `Selector().load()`, or
  a manager method — is not followed, and nor is a function declared inside
  another function. What FastAPI calls is
  [an exception](#fastapi-dependencies).
- `match` statement capture patterns are not read as bindings.
- Python call edges are not counted in `client_call_edges`, which counts calls
  into an HTTP client wrapper; they are in the graph's edge count. A `diff`
  between a tree analysed before this change and one after reports them as
  added edges.
