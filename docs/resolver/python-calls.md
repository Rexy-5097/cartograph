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

Callers are merged by name too (ADR-0011): two methods named `get` in one
file share a node, so an edge from one of them reads as from both, as an ORM
access edge from either already does. The edge's location, the call site,
says which one made the call.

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
- **It is declared twice.** The graph names a function by kind, name and file
  (ADR-0011). A callee whose name any other symbol in its file also bears — a
  second `def`, a method, a module variable, a class — would share one node
  with it, and the edge could not say which it reaches. A name a file both
  declares and imports is refused for the same reason.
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

## Known limits

- A helper that reaches a model only through a method — `Selector().load()`, or
  a manager method — is not followed, and nor is a function declared inside
  another function.
- `match` statement capture patterns are not read as bindings.
- Python call edges are not counted in `client_call_edges`, which counts calls
  into an HTTP client wrapper; they are in the graph's edge count. A `diff`
  between a tree analysed before this change and one after reports them as
  added edges.
