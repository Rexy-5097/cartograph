# Import resolution

```text
name at a use site ─► import statement ─► module ─► exported symbol ─► declaration
```

Added by the M07 remediation. M07 measured 286 `OrmAccess` edges whose model
name was imported from somewhere other than the model's own module, and a
sample showed why that matters: Onyx's Airtable connector imports `Document`
from `connectors/models.py`, a Pydantic `BaseModel`, while the SQLAlchemy
`Document` lives in `db/models.py`. Matching a name against a project-wide map
cannot tell them apart.

## What resolves

| Language | Form | Example |
|---|---|---|
| Python | absolute | `from app.models import Order` |
| Python | relative | `from .models import Order`, `from ..models import Order` |
| Python | package | resolved through `__init__.py` |
| Python | alias | `from app.models import Order as OrderModel` |
| Python | re-export | a module that imports a name and is imported for it |
| Python | star re-export | a module imported for a name that it binds only through `from .order import *` (see below) |
| TypeScript | named | `import { X } from "./m"` |
| TypeScript | default | `import X from "./m"` |
| TypeScript | namespace | `import * as m from "./m"`, and `export * as m from "./m"` for an importer of `m`: the module itself, whose member `m.x` is what `./m` exports as `x` (#252) |
| TypeScript | re-export | `export { X } from "./m"`, `export { X as Y } from "./m"`, `export * from "./m"` |
| TypeScript | export alias | `export { loadItems as fetchItems }`: importing `fetchItems` reaches the declaration `loadItems` (#193) |
| TypeScript | emitted extension | `import { X } from "./m.js"` reaches `m.ts` or `m.tsx` (`.jsx` → `.tsx`, `.mjs` → `.mts`, `.cjs` → `.cts`), as `node16`/`nodenext` resolution writes it (#221) |
| TypeScript | build alias | `resolve: { alias: { openapi: "/openapi-gen" } }` in a Vite configuration |

An absolute dotted Python path is matched as a path **suffix anchored at a
separator**, because a project may be rooted under any number of source
directories — `backend/`, `src/`, `airflow-core/src/`. `ics.models` therefore
cannot be satisfied by `analytics/models.py`. A module (`app/services.py`) and
a package (`app/services/__init__.py`) are both counted (#254).

Where several files match, the importing file's own place decides, by the
first of these that applies:

1. The directory its topmost package is in, the highest directory above it with
   an unbroken run of `__init__.py`, holds the module. In
   `svc_b/app/views.py`, `app.services` is `svc_b/app/services`, never
   `svc_a`'s. For a file in no package, its own directory holds it and no
   directory further up does. When both do, `app/config.py` and `config.py` for
   `app/main.py`, the first is meant if the file is run as a script and the
   second if it is run from the root, so the import is refused. A file that
   itself imports relatively (`from .x import y`) is in a package even without
   an `__init__.py`, so its own directory does not count.
2. Exactly one directory further up holds it, not counting one that is itself
   a package. In `services/api/scripts/seed.py`, `app.db` is
   `services/api/app/db.py`, not `services/worker`'s. In
   `tests/app/test_h.py`, with a `tests/app/__init__.py`, `app.helpers` is
   `app/helpers.py` when `tests/app/` has no `helpers`.

Otherwise the import is refused: every match is in a tree that does not hold
the importing file, or two directories that do each hold one.

A single match is taken wherever it is, with one exception. Where the directory
of the first rule has the package the import names, with an `__init__.py`, that
package is the one loaded, and a module it lacks is not taken from a tree that
does not hold the importing file: `app.helpers` in `svc_b/app/views.py` or
`svc_b/pkg/use.py` is not `svc_a/app/helpers.py` when `svc_b/app/` has no
`helpers`. A package whose `__init__.py` assigns `__path__` or calls
`declare_namespace` may have modules in other trees, and is not held to this.

A module inside
the only package that matches does not count: `plugin/plugin.py` inside
`plugin/__init__.py` is `plugin.plugin`.

A relative Python import names one path, counted from the importing file's own
directory, and only that path is looked up (#253). `from . import views` in
`shop/urls.py` is never `examples/shop/views.py`; when `shop/` holds no such
module, the import is unresolved. One dot is the directory the file is in, for
an `__init__.py` too, and `from . import x` reads that directory's
`__init__.py`, never a `shop.py` beside `shop/`.

A TypeScript build alias governs only files beneath the configuration that
declares it. Airflow has five Vite configurations, several declaring an alias
named `src`; a global alias list resolves imports into the wrong project.

A name reached through an alias, on either side, resolves to the declaration
under the declaration's own name: a call to `fetchItems` after `import {
loadItems as fetchItems }` or `export { loadItems as fetchItems }` is a call to
`loadItems`, and that is the function a client-wrapper `CALL` edge reaches.

A default import is looked up as a symbol named `default`, which only an
anonymous `export default` declaration has. So `import load from './m'`
where `m` writes `export { loadUsers as default }`, or `export default
loadUsers`, resolves to nothing, and a call to `load` gets no `Call` edge.

A specifier naming emitted JavaScript is tried only when it names no analysed
file as written, so it never changes where another import resolves. It reaches
its TypeScript source only when exactly one source exists **and** the
JavaScript file it names does not. Cartograph does not analyse JavaScript, but
discovery records which JavaScript files exist for this: with `config.js`
beside `config.ts`, the import may run either, and with `config.ts` and
`config.tsx` both present it may mean either; both are refused.

## What refuses

| Outcome | When |
|---|---|
| `Unresolved` | the module is not one the project contains — a third-party package, an unaliased bare specifier |
| `Unresolved` | an absolute dotted path matches two files, whether modules or packages, and the importing file's place does not decide between them: `from app.services import f` in `tools/run.py`, with `svc_a/app/services.py` and `svc_b/app/services/__init__.py`. A `src/` beside the importing file's directory is a tree like any other, so a test in `tests/` is refused when `src/app/db.py` and `examples/app/db.py` both match |
| `Unresolved` | an absolute import names a module that the package beside the importing file's own, or that package itself, does not have, and only a tree without the importing file has one |
| `Unresolved` | a relative import whose path is not an analysed `.py` file: a missing module, a `.pyi` stub alone, a directory without an `__init__.py`, or more dots than directories |
| `Unresolved` | a Python module `cfg.py` has a package `cfg/__init__.py` beside it: Python imports the package, and the two are not told apart here (#221 review) |
| `Unresolved` | a re-export chain exceeds four hops, or cycles |
| `Unresolved` | a `.js`, `.jsx`, `.mjs` or `.cjs` specifier whose JavaScript file exists beside its TypeScript source, or that has two TypeScript sources (`.ts` and `.tsx`), or none |
| `Ambiguous` | two barrel files export the same name |
| `NotBound` | nothing in the file binds the name |

A name whose import matches several project files, or only one in another tree,
is refused with a different reason from one whose module the project does not
contain, and the resolvers treat the two differently. A router or URL conf from
outside the project serves no route Cartograph observes; a refused one may be
any of the matching files, so none of those is left looking unmounted ([routers.md](routers.md),
[urlconf.md](urlconf.md)).

`NotBound` is deliberately **not** a refusal. A star import, a conditional
import, or a name bound by machinery this analysis does not model all land
there, and callers decide what it means for them. The ORM resolver treats it as
permissive, because refusing it would trade M07's false positives for false
negatives. It does refuse when the star imports in the file are known, by the
rules below, to bind the name to a class other than the model (#321).

That holds for a star import **in the file that uses the name**. A star import
one hop away, in the module a name is imported from, is followed (#190):

```python
# shop/models/__init__.py
from .order import *

# shop/views.py
from shop.models import Order      # Declared in shop/models/order.py
```

A star import binds what the module's `__all__` lists, or, without an
`__all__`, every module-level name not starting with `_`. It is followed only
when that is known:

| Outcome | When |
|---|---|
| `Declared` | exactly one star module, in the project, binds the name, by declaration or by a named import that resolves; through further star modules, up to eight hops from the use. Named and star hops count alike, and a named import is followed only within the first four, so eight is the limit for star imports alone |
| `Ambiguous` | two star modules declare the name. Python takes the last one, but that makes the answer import order |
| `Unresolved` | a star import leaves the project, or matches several files: it may bind the name too |
| `Unresolved` | the star module has an `__all__` that is not a literal list or tuple holding the name. A listed name is followed whether the module declares it, imports it or star-imports it in turn. A name that is not listed, a computed `__all__` (`BASE + ["Order"]`), one assigned conditionally or more than once, and one extended later are refused rather than assumed |
| `Unresolved` | the module the name is taken from binds it by a tuple, `for` or `with` target, or by a `global` in a function when the name is a module-level variable or a call in that module goes through it |
| `Unresolved` | the star module binds the name more than once, conditionally (under `if`, `try` or `with`), in a form not read, or binds it and then star-imports a module that may bind it again |
| `Unresolved` | as before, `does not declare or re-export`, when no star module binds the name; a name starting with `_` is never bound by a star import from a module without `__all__` |

The same lookup answers the ORM resolver's question about a base class bound
only by a star import in the model's own file (`from core.models.base import *`
then `class Order(TimeStamped)`, #203), through
`ModuleIndex::resolve_python_star`. So it does for a name taken from a module
that is itself imported, `models.Order` or `views.list_orders` after
`from shop import models, views`, and for a view that a URL conf has only from
`from .views import *` (#335), and for a model's name that a star import may
bind to another class (#321). A use-site star import is otherwise still
`NotBound`.

## What an axios instance's import names

An axios `baseURL` is lost, and the request matched at the wrong path, if the
module that creates the instance is taken for a third-party package. So for
that question only, an import that is not relative is also read through the
project's own configuration (#249), in this order:

1. a Vite alias, as above;
2. `paths` and `baseUrl` in the nearest `tsconfig.json` or `jsconfig.json`
   above the file, as TypeScript reads them. `extends` (one or several,
   `${configDir}` included) is applied, and so are the projects it
   `references`; comments and trailing commas are allowed. A configuration
   further up that the nearest does not extend maps nothing;
3. a package whose `package.json` is in the repository, when a workspace of
   npm, Yarn or pnpm links it, or the dependency is a `file:`, `link:` or
   `portal:` path. It is followed when `exports`, `main`, `types` and the other
   entry fields lead to one analysed source file between them. A build they name
   that is not in the repository agrees with that file when it has the same path
   below its first directory, and no other file of the package does:
   `dist/index.js` is built from `src/index.ts`, not from `src/types.ts`.
   When the fields name only a build that agrees with no file, or name nothing,
   or no workspace links the package, which file is imported is not known. The
   base is then the one that every file of the package exporting that name
   agrees on;
4. a third-party package, whether or not a `package.json` declares it.

A request is refused as `ClientPrefixUnresolved` when the import may be the
project's own and leads to no one file:

- a pattern that covers the specifier but leads to no analysed source: a
  missing file, JavaScript, or only a `.d.ts`;
- two projects of one directory that send it to different files;
- a repository package that names two sources, or no such subpath; one whose
  version the declared range does not accept, or whose name two packages share;
  and one read as a whole whose files do not agree on the name, export it from
  no file, or include JavaScript other than its build (`dist/`, `build/`,
  `out/`) and its tools' configuration (`vite.config.js`). One that cannot be followed is
  still read as third-party when none of its files imports axios or another
  repository package, and it holds no JavaScript: it exports no instance;
- a specifier npm would not accept as a package name, such as `@/api`, `~/api`
  or `#services/api`, that nothing above maps;
- a package name no `package.json` above the file declares, when there is
  evidence that it is the project's: a pattern in a configuration further up
  covers it, or its first segment, without the `@` of a scope, is a package of
  the repository or a directory anywhere in it that holds TypeScript or
  JavaScript (`src/api`, `@services/api` with a `services/` directory). An
  alias stated only in a webpack or Babel configuration in JavaScript, which is
  not read, is met this way. A `package.json` or `tsconfig.json` that does not
  parse is not evidence.

`require('./http')` and `import('./http')` name a module the same way. What they
give is refused when it is an instance, or may be, and never composed.

Every other use of imports, such as `Call` edges and constants, still reads a
Vite alias only.

## What is out of scope

`sys.path` manipulation, namespace packages, editable installs, `node_modules`
resolution, `tsconfig` path mapping and workspace packages (outside the case
above), conditional exports, and any resolution that depends on runtime state.
Each is a different mechanism; none is guessed at.
