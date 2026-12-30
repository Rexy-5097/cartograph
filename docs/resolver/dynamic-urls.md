# Dynamic URL resolution (M05)

Implemented in [`cartograph-resolver`](../../crates/cartograph-resolver/)
(`symbolic.rs`, `evaluator.rs`, `dynamic.rs`).

M04 refused any client URL it could not read literally. M05 resolves as much of
one as the source actually determines — and refuses the rest.

```
project files ─► exported constants ─► per-file Scope
                                            │
HTTP call URL ─────────────────────────────┴─► SymbolicValue
                                                       │
                                    partial reconstruction
                                                       │
                                         UrlObservation ─► M03 ─► M04 matcher
```

## The symbolic value model

| Variant | Meaning |
|---|---|
| `Literal` | fully determined |
| `Unknown { name }` | a value this analysis cannot determine |
| `EnvVar { name }` | an environment read — **never performed** |
| `Unsupported { source }` | a form this analysis does not interpret |
| `Concat { parts }` | an ordered sequence |

`Unknown` and `Unsupported` are deliberately distinct: a value not determined
versus a form not interpreted. The difference decides whether a gap is worth
closing.

**There is no way to flatten an unresolved value into text.** `as_literal()`
returns `Option`, so a caller wanting a string must confront the case where
there isn't one. Unresolved values render as `{unknown}`, `{env:NAME}` and
`{unsupported}` — markers chosen to be impossible to mistake for a path
segment. A test asserts none can render as `undefined`, `null`,
`[object Object]` or an empty string, which is the failure mode that would put
a plausible-looking URL into the graph.

## Supported expression grammar

| Form | Result |
|---|---|
| `"literal"` | `Literal` |
| `` `text ${expr} text` `` / f-string | `Concat` of parts |
| `a + b`, as a constant's value or written directly as the request argument | `Concat` of the operands, each a literal or one of the forms in this table |
| a bound module constant | that constant's value, resolved transitively |
| a local `const` in scope at the request, in TypeScript | the value it is declared as (below) |
| a member of a module `const` object, `URLS.orders`, or of a string enum, in TypeScript | the text its literal gives it, unless something may change it (below) |
| a call of a helper with one `return`, `itemsUrl(id)`, in TypeScript | what the helper returns, with the arguments in it (below) |
| `q ? "?q=" + q : ""` at the end of a TypeScript request's URL | a query; the path is unchanged (below) |
| `process.env.NAME`, `import.meta.env.NAME`, `os.environ["NAME"]` | `EnvVar` |
| an unbound identifier, `a.b` | `Unknown` |
| any other call, an index, parentheses, any other operator | `Unsupported`; in a TypeScript request's URL that starts with text, one unknown piece |

Everything else is `Unsupported`. **This is not a JavaScript engine**: it does
not execute code, read the environment, touch the network, or consult a model.
An interpreter that handled "most" expressions by approximating the rest would
produce URLs that look right and are not.

Besides **module-scope** constants, only a TypeScript local `const` is read
([below](#local-constants-and-chains-in-a-typescript-request)): any other
local's value depends on control flow this analysis does not model, and a local
of the same name hides the constant. Constant chains resolve transitively
through a depth limit, so a cycle terminates as `Unknown`.

A constant binds only when it is a top-level TypeScript `const` or a Python
assignment at module level, and its value *is* one of the forms above, and
nothing else in the file is seen to bind the name:
- **another assignment, `def` or `class`**;
- **an import** of the name. In Python, an unconditional import written
  before the assignment does not count unless a module-level read that names
  the constant (another string constant's expression, a module-level
  request's URL) lies between them, or on the import's line;
- **a Python star import** written after it, or before it with such a read
  between or with the assignment conditional (a TypeScript `export * from`
  binds nothing locally).

A request in a class body written at module level (or in such a class body)
counts as a module-level read, because that body runs while the module loads.
In a Python f-string, a substitution with a format spec, a conversion or a
self-documenting `=` (`{n:03d}`, `{x!r}`, `{x=}`) is not evaluated, and an
f-string operand of a `+` chain keeps its substitutions. An implicitly
concatenated string (`"/api/a/" "sub/"`) is not bound as a constant, although
written directly as a route path or request URL it is read as the one string
it is. A lambda or generator
expression in a class body or at module level counts as a load-time read, and
a request run by a module-level call while the module loads is resolved only
with the constant's final value. After a Python star import, an
assignment not in column 1 (under `if`, `try`, `with`, or after `;`) is not a
constant.

A Python import inside a function or class body does not refuse the constant;
it hides it for requests in the innermost body containing the import (an
import in a class body also hides it from that class's methods, which is
conservative).

A name the file declares at module level is never taken from an import. A
read that names the constant between its import and its assignment refuses
the constant for every use, including requests made after the module loads.
The parser records each variable's value span, with parentheses, `as` and
`satisfies` looked through, and the string must cover it exactly:
`'/api' as const` binds, while `isProd ? PROD : '/api'`, `base ?? '/api'` and
`'/api'.replace(…)` contain a string and do not.

**A local binding shadows the constant (#172).** In

```ts
const BASE = '/admin';
export function load() { const BASE = '/public'; return fetch(`${BASE}/orders`); }
```

the request reads the function's `BASE`, and resolving it with the module's
would link it to `/admin/orders`. Any other binding of a name a request's URL
reads hides the constant (or an imported value) from the requests in that
binding's scope: a parameter (also of a method, an arrow function or a Python
`lambda`), a `const`, `let`, `var`, `using`, function or class declared in an
enclosing function or block (a `var` in a loop head binds for the whole
function), a local assignment, a `catch` or `except … as` binding, a `for`,
`with … as` or comprehension target, a `match` capture (`case BASE:`,
`case [BASE, *_]:`, `case _ as BASE:`; not a dotted value such as
`case Consts.BASE:`, nor `_`), a destructured name, `:=`, `+=`, or an
assignment after `global`. The scope is the function or method the
binding belongs to, functions nested in it included; a class body, but not the
methods and classes nested in it, which do not see its attributes; or, for a
binding outside any function or class (a module-level `for` target or tuple
assignment, `global`, a module-level callback's parameter), the whole file.
Of these only a TypeScript `const` is read as its own value, `/public/orders`
here; any other leaves the request unresolved rather than resolved with either
value. In TypeScript only a binding in scope at the
request counts: a `const` in a block the request is not in leaves the constant
in force. A module-level rebinding is seen only by requests whose URL names
the constant itself; another constant built from it, and a file importing it,
still read the assigned value.

## Local constants and chains in a TypeScript request

The URL a TypeScript request is given is also read from its syntax tree (#343,
`typescript/url_values.rs` in the parser, `url_values.rs` in the resolver):

```ts
async function load(id: string, q: string) {
  const url = `/api/orders/${id}/items`;
  await fetch(url);                                      // /api/orders/{*}/items
  await fetch("/api/orders?" + new URLSearchParams({ q }));       // /api/orders
  await fetch("/api/orders/" + encodeURIComponent(id) + "/items");
  await fetch(`/api/orders${q ? `?q=${q}` : ""}`);                // /api/orders
}
```

- **A local `const`** has one value, so it is read as the expression it is
  declared as. Names in that expression are looked up where the constant is
  declared, not where the request is. A `let`, a `var`, a parameter, a loop or
  `catch` variable and a destructured name are not read, even when nothing
  writes to them again.
- **An operand of a `+` chain that is not read**, such as a call, is one unknown
  piece, as a template's substitution is.
- **A choice between a query and nothing** at the end of the URL leaves the path
  as it is: every outcome is empty or starts with `?` or `#`. Every other
  choice, `q && "?q=" + q` included, is not read.

The result is used only when it **starts with text**. Otherwise the URL is
handled as the call writes it, and refused for the same reason as before. A URL
the call does not write as a template is refused too when something that is not
read follows a letter or digit, `"/api/orders" + suffix(id)`: it may be a
query, more of the path, or the rest of the word. The same holds after a
constant, `ORDERS + suffix(id)`, in this file or another. One chain is still
read as before #343: a plain name after a constant, `ORDERS + q`, is one unknown
segment. At most 256 values, 16 deep, are read for one URL; past that nothing
is.

A URL that starts with text is a string, so the global `fetch` sends a GET when
it is given no method, however the URL is written
([matching.md](matching.md#method)).

## Objects of addresses

In TypeScript, `URLS.orders` and `URLS["orders"]` are the text that the object
of a module-level `const` gives the member (#343):

```ts
const BASE = "/api";
export const URLS = { orders: `${BASE}/orders`, v1: { list: "/api/orders" } } as const;
export enum Api { Orders = "/api/orders" }
```

- The object may be nested, `as const`, `satisfies` a type or in
  `Object.freeze(…)`, and may be another constant's member or spread.
- The **last** entry that gives the member a value decides. One after it that
  may replace it, a computed key or a spread of something not known, refuses it.
  A getter, a method and a choice between two values are not read.
- The object is found as an import is ([imports.md](imports.md)): under an
  alias, through a barrel, a namespace (`urls.URLS.orders`) or a Vite alias, and
  so is a plain constant. A member of a string enum is its text.
- A name in it is read **in the file that declares the object**.

A member is refused when some file may change it. What counts is a write, by
assignment, `delete`, a destructuring or `Object.assign` and its like, to that
member, to a computed one, or to what it is in; and the object itself being
handed to other code: as an argument, under a local name, in another object, by
`return` or as a JSX property. Reading a member, exporting the object and
`Object.keys` leave it as it is. A spread, a destructuring, `Object.values` and
`Object.entries` leave its own texts as they are, and hand on the objects in it.
This is the same in every file, for a member of an import, `const v1 = URLS.v1`,
and for an object reached through a namespace, `use(urls.URLS)`. Handing on the
namespace itself, or a computed member of it, hands on every object it exports.
`as const` rules out what is handed on, and `Object.freeze` does for the
object's own members. A change that only a test file makes counts for the
requests of tests alone.

Not seen: a change made in a JavaScript file; and one to an object that a file
exports both by name and by default, when it is imported by default and handed
on.

At most 4,096 values are read of one constant, where each text, name, object and
piece of a template counts. **An object with more is not read at all**, and every
request that uses it is refused: 200 resources with four addresses each, built on
a `BASE`, are read, and 300 are not.

Not read: an object below module level, a static field of a class,
`this.base`, an object that is a file's default export, a destructured member
(`const { orders } = URLS`), and `URLS.order.replace(":id", id)`.

## Helpers that build an address

In TypeScript, a call of a project function that can give only one thing is read
as what it returns (#343):

```ts
export const itemsUrl = (id: string) => `${BASE}/orders/${id}/items`;
export const urls = { orders: { items: (id: string) => itemsUrl(id) } };

fetch(urls.orders.items(id));   // /api/orders/{*}/items
```

- The function has **one `return`, as its last statement**, or is an arrow with
  an expression. Local `const`s and a check that throws may come before it. Two
  `return`s, a choice between two addresses, `async`, a generator and a getter
  are not read.
- It is a `const`, a function declaration, a member of an object, or one of
  those imported or declared in a function around the request. One that is
  replaced, `urls.items = other`, is refused as a changed member is. A `let`, a
  parameter, a method of a class and what a call gives
  (`useCallback(() => …)`) are not followed.
- **Its names are read in its own file, and the arguments where the call is.** A
  parameter is the argument only when it is a plain name that the function never
  writes to. A destructured or a rest parameter, an argument left out and one
  after a spread are one unknown piece.
- **A default is used when the argument is left out** or is `undefined`: with
  `` (id = "") => `/api/orders/${id}` ``, a call without an id is `/api/orders/`,
  the list. A default that is not text, or that names another parameter, is one
  unknown piece. So is an expression with a fallback in the address itself,
  `` `/api/orders/${id ?? ""}` ``, even when the call leaves `id` out.
- Calls are read 8 deep, which also ends a helper that calls itself.

What it gives still has to start with text: with a `path` that is not known,
`` (path) => `/api${path}` `` is refused, and with `"/customers"` it is
`/api/customers`.

## Cross-file constants

Only **exported** constants are visible to importers — resolving a private one
would assert what the importing module cannot see. Import resolution is a
restricted relative-path join: no `node_modules` walk, no `tsconfig` aliases.
An unresolved specifier contributes no bindings, so its constants stay unknown.

A constant exported under an alias, `export { BASE as API_BASE }`, is visible
as `API_BASE` and not as `BASE` (#193). A specifier naming emitted JavaScript,
`import { API } from './config.js'`, reaches `config.ts` under the rule in
[Import resolution](./imports.md): only when exactly one TypeScript source
exists and the JavaScript file does not (#221). A TypeScript request's URL
also follows a constant through a barrel that re-exports it
(`export { API } from './config'`) and a Vite alias, and reads the names in its
value in the file that declares it: the `BASE` of `config.ts`, never one of the
same name in the importing file (#343).

A Python module declares no exports: any module-level name can be imported by
name. `from .config import API`, `from pkg.config import API` and their `as`
forms bind the constant when every step is provable (#221):

- the import is written at module level, outside any `if`, `try` or `with`,
  and the importing module has no star import;
- the name resolves through [Import resolution](./imports.md) to one
  declaration in one project module, following at most the same four
  re-export hops (`pkg/__init__.py` re-exporting `from .config import API`
  counts as one); a module that matches no file, or several
  that the importing file's place does not decide between, a module `cfg.py`
  with a package `cfg/` beside it (Python imports the package, and which file
  is meant is not decided here), or two imports of the name that disagree,
  bind nothing;
- that module assigns the name exactly once, at module level and
  unconditionally, to a value fully known from the module alone (a literal,
  or one built from its other such constants, `API = BASE + "/v1"`), and
  binds it no other way: not again, not by an import or a later star import,
  not as a module-level `for`, tuple or `with` target, and not through
  `global` in a function.

Only a name imported by name is followed. `import pkg.cfg as m` with
`m.NAME`, or `from pkg import cfg` with `cfg.NAME`, reads an attribute of a
module object, and stays unknown.

The importing module's own bindings win as they do for its own constants: an
assignment or definition of the name there refuses it, and a parameter or
local of that name hides it in the function that binds it (#172). Anything
else stays unknown, and a URL built from it stays `ClientPrefixUnresolved`.

## URL helpers over string enums

A request whose URL is a project-local helper applied to a string enum member,
`api.get(apiUrl(ApiEndpoints.part_list))`, is resolved when every piece is
uniquely declared and of a shape that can be read without running it
(`resolve_enum_url` in `crates/cartograph-resolver/src/dynamic.rs`):

- the enum member is a string literal (`part_list = 'part/'`);
- the helper copies its first parameter into a local, prefixes it when it does
  not start with `/` (`if (!url.startsWith('/')) { url = apiPrefix() + url; }`),
  and returns it;
- the prefix function only returns a literal path (`return '/api/';`);
- every other statement in the helper is a branch on one optional parameter
  (`if (url && pk) { … }`), so a call that omits that parameter skips it.

The result is `/api/part/`, the evidence names the helper and the enum, and
the normalisation note `EnumUrlBuilder` marks the call.

**A primary key as a second argument (#125).** One branch on the second
parameter may be the detail branch, written exactly as:

```ts
if (url && pk) {
  if (url.indexOf(':id') >= 0) { url = url.replace(':id', `${pk}`); }
  else { url += `${pk}/`; }
}
```

A call that supplies a second argument, `apiUrl(ApiEndpoints.part_list, pk)`,
then resolves to the detail path: `/api/part/{pk}/`, or, for an enum value
with an `:id` segment such as `'selection/:id/entry/'`,
`/api/selection/{pk}/entry/`. The argument is an unknown position, so the match
is at most strong, never exact.

This rests on one stated assumption: **a supplied argument is taken as
present.** JavaScript takes the branch only when the argument is truthy, which
no static reading can know. On InvenTree `d96174c`, every call of this form
that reached a route went to a detail or action view, and the derivation
records that the assumption was made. A second argument written as a value
JavaScript treats as false counts as no argument, and the list path is
resolved instead. The recognised spellings are `undefined`, `null`, `false`,
`NaN`, any zero (`0`, `-0`, `0x0`, `0n`), an empty string or template, and
`void` of anything, each optionally in parentheses.

The call is refused, as before, when:

- the helper has no detail branch, or another branch on the same parameter;
- the path has no trailing slash (the key would be glued onto the last
  segment), `:id` inside a longer segment, or any other `:` placeholder;
- the call passes a third argument (placeholders such as `pathParams` are not
  read) or a spread.

## Environment variables

`process.env.API_URL` becomes `{env:API_URL}`. **The variable is never read.**
Substituting the analysing machine's environment would leak configuration into
the graph, make results depend on where the analysis ran, and assert a
deployment fact the source does not contain. A test uses `PATH` — set on every
machine — to prove no value appears.

## Integration with the M04 matcher

A resolved URL becomes an ordinary `UrlObservation` and flows through M03
canonicalisation and the M04 matcher **unchanged**. Every M04 rule therefore
applies to dynamic URLs automatically: static segments compare exactly,
ambiguity produces no edge, and a route with no discriminating static segment
is never accepted.

That is the guard against this milestone's obvious failure mode — resolving
more URLs producing more matches, including wrong ones. A dynamic URL earns an
edge under exactly the same evidence a literal one would. A test pins that a
resolved URL still cannot be swallowed by a bare catch-all.

A URL whose **prefix** is unresolved is still refused, because its segment
count is unknown and no alignment is safe.

## Confidence and evidence

M05 adds no new confidence tier. A resolved URL is matched on its merits, so it
receives the M04 prior its evidence earns — 0.98 when fully resolved and
exactly matching, 0.80 when a position stays undetermined. These remain
uncalibrated priors until M08.

Evidence records what resolved and what did not, naming the constant and the
reason for each gap — never a value that was not determined.

## Paths of routes

A route's path is read with the same constants, by the same rules (#323):
`@app.get(STATS)`, `path(f"{API}orders/", view)`, `PREFIX + "/orders"`. Only a
path known in full is matched. The prefix of a router or an `include(...)` is
not read this way: it must be written out ([routers](routers.md)). Nor is a
constant reached through its module (`constants.STATS`) or a settings object.

## Known limitations

- **Runtime-configured SDK clients are not resolvable.** Clients that take a
  base URL from `import.meta.env.VITE_API_URL ?? ""` at construction
  time have no statically determined prefix. This is the dominant real-world
  pattern in the corpora tested, and refusing it is correct: the value is
  genuinely unknown. Clients of `@hey-api` packages are the exception: they are
  read at the path of the specification they are generated from
  ([client-bases.md](client-bases.md)).
- Outside a TypeScript request's URL, object and config-field bases
  (`config.baseUrl`) are `Unknown`. In one, they are read as
  [above](#objects-of-addresses).
- No `tsconfig` path aliases, no `node_modules` resolution, no index-file
  resolution beyond the common extensions.
- Local variables other than a TypeScript `const` are never bound, nor are
  function parameters, except those of a
  [helper](#helpers-that-build-an-address) at a call of it.
- Conditional expressions (`a ?? b`, `a ? b : c`) are `Unsupported` rather than
  explored as alternatives, except a TypeScript choice between a query and
  nothing at the end of the URL.
- `new URL(…)` and `new Request(…)` are not read, nor is a variable in a
  request's configuration object, `axios({ url })`.
- A URL helper's second argument is assumed truthy when supplied (see
  [URL helpers over string enums](#url-helpers-over-string-enums)). A key that
  is falsy at runtime, such as an id of `0` or an unset variable, requests the
  list route, and that is not what is resolved.
