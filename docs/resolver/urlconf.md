# Django URL-conf composition

```text
path("api/instances/", include("plane.license.urls"))   plane/urls.py
path("admins/", InstanceAdminEndpoint.as_view())        plane/license/urls.py
                                             ─► api/instances/admins/
```

Added by the correctness-recovery programme (BUG-0002). The 2026-10-30
large-codebase assessment found that `path("api/", include("app.urls"))` was
recorded as a route whose handler is `include`. A frontend call to a path under
the mount matched the mount itself, and the view behind it matched nothing.
Both of Plane's HTTP edges, and 54 of Label Studio's, pointed at `include`.

## The model

A Django mount is not a route, so the parser records it separately, as a
`UrlConfInclusion`: the prefix, and what is mounted. `UrlConfIndex`
(`crates/cartograph-resolver/src/urlconf.rs`) then composes the prefix an entry
is served under, the way [routers.md](routers.md) composes a `FastAPI` router's.
The unit is different: a Django entry names no receiver, so what gets mounted
is a module or a list inside one, and entries are placed by file and position.

## What composes

| Mount | Example | Mounted |
|---|---|---|
| A dotted module | `include("plane.license.urls")`, `include(("x.urls", "x"))` | every entry in that module |
| An imported module | `from proj.shop import urls as shop_urls` or `import shop.urls as shop_urls`, then `include(shop_urls)` | every entry in that module |
| A dotted name through an import | `import part.api` then `include(part.api.part_api_urls)`; `from shop import api` then `include(api.shop_urls)`; `from . import api` then `include(api.urls)` | that list, or that module |
| A module's `urlpatterns` by name | `from .analytic import urlpatterns as analytic_urls`, `include(shop.urls.urlpatterns)` | every entry in that module, including any appended later |
| An imported or local list | `include(extra_patterns)`, `include((_api_urlpatterns, app_name))` | the entries inside that list |
| An inline list | `include([path(...), ...])` | the entries written inside it |
| A list spliced into `urlpatterns` | `urlpatterns = [*analytic_urls]`, `urlpatterns = [...] + api_urls`, `urlpatterns += api_urls`, `urlpatterns.extend(api_urls)`, `urlpatterns = api_urls` | as above, with an empty prefix |

A dotted name is read through what the file binds its first part to where the
mount is: the module-level imports before it. An import inside a function or
class binds nothing at module level. An import that binds the first part to a
module (`import a.b`, `import a.b as c`, `from p import c`, relative or not)
makes the name a module or a list in one, and it composes like any other
mount. A first part the file declares itself (`api = DefaultRouter()`), or one
an import binds to an object, is not a module, so `include(api.urls)` mounts
nothing — however well some `api/urls.py` would fit the name. The same holds
further along: with `c = Router()` in `pkg/__init__.py`, or
`from .v2 import api` there, `include(pkg.c.urls)` and `include(pkg.api.urls)`
mount nothing.

A bare name is read the same way: every list the file assigns to it before the
mount, and every module-level import before the mount that binds it. A mount
written inside a function reads the names when the function is called, so for
it every module-level binding counts, wherever it is in the file. The
right-hand side of `urlpatterns = [path("api/", include(urlpatterns))]` reads
the binding before the assignment, never the list it builds.

When a name has more than one binding there, every one is mounted. Python takes
one, but this analysis does not tell branches apart, and two bindings are
usually alternatives: an optional app's `try: from extras.urls import
extra_urls` / `except ImportError: extra_urls = []`, an edition switch
`try: import ee.urls as edition_urls` / `except ImportError: import
ce.urls as edition_urls`, or `api_urls = api_urls + [...]` after importing
`api_urls`, or two assignments: `if`/`else`, `try`/`except`, or
`api_urls = format_suffix_patterns(api_urls)`. Each is then served under the
mount, and none is left looking like a root.

Composition is plain string concatenation, as Django does it: `"api/"` +
`"instances/"`, and `"api"` + `"x/"` really is `"apix/"`. Nothing adds or drops
a separator.

A `re_path` mount composes only when its pattern is an **anchored literal**:
`^` (consumes nothing) or `^api-auth/` (consumes exactly `api-auth/`). Django
searches for the pattern and passes the rest of the path on, so that reading is
exact. Any other regex is not interpreted.

## What refuses

| Outcome | When |
|---|---|
| `Unresolved` | the mount's pattern is not a plain string, or is a regex other than an anchored literal |
| `Unresolved` | mounts cycle, or nest deeper than twelve |
| `Ambiguous` | a module or list is mounted in more than one place, under prefixes that differ |
| `Unresolved` | the target matches more than one project file, with [nothing to decide between them](imports.md#what-resolves), or only one in another tree that it cannot mean, and this module or list is one of them and is not certainly mounted elsewhere. An include that adds nothing to the path (an empty prefix, at the root) leaves it placed as written |
| — | the target cannot be found: DRF's `router.urls`, an attribute of an object, a call such as `include(api.get_urls())`, a dotted path that matches no file |

Every refusal leaves the entry **exactly as written**, as in
[routers.md](routers.md). A `re_path` entry whose pattern holds a regex
character (`^ $ \ [ ] + ? ( )`) is never composed, because it is never
interpreted; one without, such as `re_path(".*", ...)`, is composed like a
`path` entry. It still counts as a route that may take a request before
another ([matching.md](matching.md#a-route-that-was-not-read)). The pattern may be written with constants, `path(STATS, view)`:
one known in full is read as though it were written out (#323), and for that
`path` has to be Django's own, by its import. A target that cannot be found mounts nothing, so the module or
list it names is placed as though nothing mounted it.

## Placed, and served

Composition **places** each entry: it applies the prefix every chain of mounts
the analysis can see agrees on, and a module no visible mount names is placed
as a root. Two chains that agree — a module two app confs both include under
`api/`, say — place it where both do.

A mount written in a test module never places a production module or list
that production also mounts. A test module is recognised by name: under a
`tests` or `test` directory, or named like Django's default test pattern
`test*.py` (`tests.py`, `test_views.py`), pytest's `*_test.py`, `*_tests.py`,
or `conftest.py`. InvenTree's `test_serializers.py` has `urlpatterns +=
backendpatterns`; Django serves that only while a test overrides
`ROOT_URLCONF`, and counting it would move production entries from where
production serves them. Production code that only test modules mount under a
prefix — the root conf a test conf wraps at `testing/`, a reusable app its
test conf mounts at `api/` — is served where settings say, which this analysis
does not read, so its entries are marked, never joined at the test prefix or at
the root. A test module's mounts of other test modules still count, and a test
conf that splices the root conf with no prefix moves nothing.

Placement is a best reading, not always a path Django serves. So each entry's
placement is checked against **every path it can be served on**, one per chain
of mounts that reaches it, where:

- a chain through a mount whose pattern cannot be read, through a cycle, or
  deeper than twelve mounts is served somewhere unknown;
- a chain that ends at a module nothing visibly mounts is served from the root
  only if that module could be `ROOT_URLCONF`: it binds `urlpatterns` at
  module level, by assignment, by importing it, or by star-importing a module
  that binds it. Settings are not read, so that is how the root URL conf is
  recognised. Django serves a module on its own only as a root URL conf, so a
  module that binds no `urlpatterns` and that nothing visibly mounts is mounted
  by something this analysis did not resolve.

More than 64 distinct paths are given up as unknown. A module that many
chains pass through is walked once; that is for speed, and changes no answer.

An entry whose placement is **not one of those paths** gets the note
`MountPrefixUnknown`, and **no request is joined to it**. The note is not in
any output; it is seen through the `RoutePrefixUnknown` reason when the entry
is the route a call would have been joined to. It keeps its
placement, so it still competes there as a rival: if it ranks first and the
call would otherwise be `Exact` or `Strong`, the call is refused with
`RoutePrefixUnknown` rather than handed to a less specific route behind it;
if it ties, the result stays `Ambiguous` ([matching.md](matching.md)). A module
mounted both at `""` and at `v1/` is served exactly where it is written, so its
entries are not marked; mounted only at `a/` and `b/`, they are.

Before issue #122 a module nothing visibly mounts was always served as a root.
InvenTree mounts its API lists with `include(part.api.part_api_urls)` after
`import part.api`, a form that was not composed. Each list looked mounted by
nothing, and `GET /part/` was joined to `SupplierPartList`, which is served at
`/api/company/part/` (issue #122,
[BUG-0010](../../agentos/artifacts/bugs/ART-BUG-0010-unmounted-urlconf-served-at-root.md)).
That form now composes, and a list module mounted by something that still
cannot be resolved is marked instead of joined.

Known limits:

- A module that binds `urlpatterns` and is mounted only by something this
  analysis cannot follow (an unrecognised mount callable such as the legacy
  `url()`, an `include(...)` of a call) is still treated as a possible root,
  because nothing distinguishes it from the root URL conf. Its entries are
  joined as placed.
- The check is per module, not per list. A list in a module that can be a root,
  or in a mounted module, takes that module's placement even when nothing
  mounts the list itself.
- `name += [...]`, `name.append(...)` and `name.extend([...])` on a list that
  is mounted on its own add entries outside the list as written, and those are
  placed with the module. When the module can be a root, they are joined at
  their written path although Django serves them under the list's mount. This
  predates issue #122.
- A splice is taken to reach the module's final `urlpatterns`. When
  `urlpatterns` is later rebound or wrapped
  (`urlpatterns = [path("api/v1/", include(urlpatterns))]`), the spliced list
  is served under the wrapper, but it is placed at the root and not marked.
  Before issue #122 the splice was not read and the list was placed there
  anyway.
- A marked entry rivals only where it is placed. A generic route can still
  capture the path the marked entry is really served on.
- A name with several bindings mounts every one, so a dead binding is mounted
  too: `from shop.api import api_urls` followed by an unconditional
  `api_urls = [...]` mounts both lists, although Python serves only the
  second.
- Every assignment of a mounted name before the mount is mounted, so after
  `extra = [a]` and then an unconditional `extra = [b]`, `include(extra)`
  serves both lists although Python serves only `b`; this analysis does not
  tell a rebinding from an `if`/`else` branch.
- A test conf that mounts an app with no prefix is trusted: if production
  mounts that app only through something this analysis cannot follow
  (`include(settings.API_URLS)`), the app is placed at the root unmarked.
- Test modules are recognised by name only. What a production module named
  like one (`testing.py`) alone mounts is marked rather than joined.
- A dead binding of a mounted name is mounted too, and composed under the
  mount: after `from shop import urls as shop_urls`, an unconditional
  `shop_urls = [...]` leaves `shop/urls.py` joined under a prefix Python does
  not serve it on.
- [Router mounts](routers.md) have a separate prefix resolver. Both
  resolvers refuse to link routes with unconfirmed mounts.

## What is out of scope

- DRF routers and their `router.urls`. A django-ninja API's `api.urls` is
  followed, by [router composition](routers.md#django-ninja).
- `path("admin/", admin.site.urls)`, which is still recorded as an entry whose
  handler is `admin.site.urls`.
- `ROOT_URLCONF` and `urlconf=` overrides read from settings.
- `i18n_patterns`. Entries written inside it are placed without the language
  prefix Django adds, and are not marked.
- A module mounted under two different prefixes is placed as written, because
  it is ambiguous, although Django serves it at both. This matches the router
  policy, and it is a known recall cost. Unless one of the two serves it as
  written, its entries are marked, so no request is joined to them; a generic
  route at one of the real paths can still capture it (see Known limits).

## Where the handler is declared

A URL-conf entry names its view by *reference*: `views.list_orders` is written
in `urls.py` and declared in `views.py`. The request edge ends at the
declaration, which is the node the view's own model accesses start from, so a
request can be followed to a table through the standard Django layout
(`cartograph_resolver::handlers`).

| Written in the URL conf | Resolved to |
|---|---|
| `list_orders`, after `from .views import list_orders` (with or without `as`) | the function |
| `views.list_orders`, after `from . import views` or `from shop import views as v` | the function |
| `shop.views.list_orders`, after `import shop.views` (or `as sv`) | the function |
| a name a `views/` package re-exports, by name or with `from .orders import *` (#335) | the function, in the file that declares it |
| `list_orders`, after `from .views import *`, when nothing else in the file can bind it at module level, and no function, class, lambda or comprehension around an entry of that name binds it (#335) | the function |
| `OrderView.as_view()`, `views.OrderView.as_view()` | the class |

The edge's evidence names the declaration and the import that led to it.

Refused. The edge then ends at the **route** node, named by its path, and never
at a node named by the reference: that would be the identity of any function
of that name in the URL conf. Refused when:

- an import that is ambiguous or leaves the project, and a name imported twice
  from different modules;
- a name that means more than one thing in the declaring file: a function and
  a method of the same name share one node, and a later `name = wrap(...)`
  rebinds it;
- a module alias reassigned in the URL conf (`views = api_views`);
- `views.list_orders` after `from shop import views` where `shop/__init__.py`
  binds `views` to something else: that is the package's attribute, not the
  module `shop/views.py` (#252). What counts as binding it is listed under
  [Python helper calls](python-calls.md#what-refuses). A star import from
  outside the project that could bind `views` does not refuse it: the edge
  states the assumption that it does not;
- a name that is neither a function nor a class, such as a module-scope
  `orders = OrderView.as_view()`;
- `function.as_view`, and a bare class without `as_view`;
- a name both declared in the URL conf and imported into it;
- a name declared in the URL conf where a star import may supply the
  binding a route sees: a star import between the declaration and the
  *last* route using the name, or before it when the declaration is
  conditional or comes after the first route. A route written inside a
  function may run at any time after the function's `def`, so it counts from
  its own line to the end of the module; a route in a class body counts at
  its line, where the body runs. One answer serves every route of a name, so
  a route that saw the local view is refused with the rest. A route built in
  a `lambda` is taken at its line. A star module may bind the name when it is outside the project,
  or binds it at module level by declaration, by import, or through a star
  chain that may (a chain back to the URL conf adds nothing). `__all__` is
  not read, and bindings by a tuple, `for` or `global` are not seen.

Not refused, and a known limit: a view name that the URL conf declares or
imports by name is resolved at module level wherever it is used. A parameter, a
local, a nested `def` or the variable of a comprehension or lambda of that name
is not seen, and the edge goes to the module-level view. After a star import it
is seen, and refused.

### Which methods a class serves

Django and Flask answer a request with the method of the class that is named like
it. So a class-based view that has no `post`, its own or inherited, does not serve
a `POST`, and such a request is not linked to it (#343). The bases are followed
through the project, and what the frameworks' own bring is known:

| Base | Methods |
|---|---|
| `View`, `APIView`, `GenericAPIView`, the mixins of `django.views.generic` other than `DeletionMixin`, those of `rest_framework.mixins` and of `django.contrib.auth.mixins`, `SuccessMessageMixin`, `ABC` | none |
| `TemplateView`, `ListView`, `DetailView` and the views of dates | `GET` |
| `FormView`, `CreateView`, `UpdateView`, `LoginView` and the forms for a password | `GET`, `POST`, `PUT` |
| `DeleteView` | `GET`, `POST`, `DELETE` |
| `RedirectView` | all |
| `ListAPIView`, `RetrieveAPIView`, `CreateAPIView`, `UpdateAPIView`, `DestroyAPIView` and those that combine them | those of their names; an update is `PUT` and `PATCH` |
| `ObtainAuthToken` | `POST` |
| Flask's and Quart's `MethodView` | those it has functions for, and the `methods` it states |
| Flask's and Quart's `View` | its `methods`, or `GET` |

`http_method_names` keeps methods out when it is a list of plain strings; any
other value rules nothing more out. The same table is used for a view of a
framework that the URL conf names itself, `TemplateView.as_view(…)`.

The methods are taken as **not known**, and the view keeps every request, when:

- a base is not in the table and not read, such as one of another library, a call
  or `ListView[Order]`; view sets are such a base;
- the class itself or a base may be either of two, in the file that declares it or
  in the one that names it: `try: from lib import Upload` with a `class Upload` of
  the project under `except ImportError`. An import of the same name counts
  wherever it stands in the file, and so does a star import that may bring it;
- a class has a metaclass, a `dispatch`, `setup`, `as_view`,
  `http_method_not_allowed`, `__getattr__`, `__getattribute__`, `__new__` or
  `__init_subclass__` of its own, uses `locals()`, `exec` and the like, or sets
  something on itself that may be a method (`self.post = …`,
  `setattr(self, name, value)`);
- a class is decorated, except by `method_decorator(…, name="get")`, by a
  decorator of Django's own on `dispatch`, or by drf-spectacular's
  `extend_schema`;
- the application gives the class to something else, or changes it: `add(Orders)`,
  `for view in (Orders, Items)`, `Orders.post = answer`. This goes by the last
  name, so any class of that name counts. What only a test does this to is left
  as it is;
- its name starts in lower case, or its file has a syntax error;
- no method at all is found.

A view held in a variable (`order_list = OrderList.as_view()`) or wrapped
(`login_required(OrderList.as_view())`) names no class, and keeps every request
too. In Flask the object of `add_url_rule` has to be of a class imported from
Flask or Quart, and the call must not give methods itself.

Two limits are deliberate:

- **A wrapper call names no handler.** In `login_required(views.orders)` the
  view is what the wrapper returns, which is not known here. The entry is
  recorded with no handler and its edge ends at a route node.
- **A class-based view is reached, not entered.** No edge is drawn from the
  class to `get` or `post`. Those methods are separate nodes, and every class in
  the file that defines a `get` shares one
  ([ADR-0011](../adr/ADR-0011-node-identity-within-a-graph.md)), so the edge
  would also claim the other classes' model accesses.
