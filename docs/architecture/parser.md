# Parser architecture (M01–M02)

Implemented in [`crates/cartograph-parser`](../../crates/cartograph-parser/).
Tier 1 of the two-tier analysis ([ADR-0002](../adr/ADR-0002-two-tier-analysis.md)):
it answers **"what does this file say?"** and nothing else.

## Boundary

```
source text ──► Analyzer ──► FileAnalysis (facts + diagnostics)
```

- **tree-sitter is contained.** It appears in exactly one private module
  (`src/typescript.rs`); no public signature names a tree-sitter type. The
  integration tests exercise the crate purely through its own model, so a
  grammar upgrade or runtime swap cannot break consumers.
- **The fact model is language-neutral** (`src/model.rs`). The Python
  extractor (M02) produces the same `FileAnalysis` from a different grammar:
  `src/typescript.rs` and `src/python.rs` are peers behind one
  `Analyzer::dispatch`, sharing `src/syntax.rs` for span/text handling so a
  span means the same thing in both languages. Adding a language is a new
  private module plus one dispatch arm.
- **Facts are observations, not claims.** A `CallSite` is not a resolved call;
  an `HttpCallObservation` is not an `HttpCall` edge; an import specifier is a
  string, not a resolved dependency. Only the resolver (M03–M06) turns
  observations into evidenced edges. This distinction is load-bearing for the
  whole product (RULES 007–010).

## Extracted facts

| Fact | Contents |
|---|---|
| `FileAnalysis` | repo-relative path, language, `ParseStatus`, fact lists, diagnostics |
| `Import` | specifier, default/namespace/named (+aliases), type-only, span |
| `Symbol` | kind (function/class/method/variable/interface/type-alias/enum), name, `is_async`, enclosing symbol, export status, span |
| `CallSite` | callee (identifier or property chain), `is_new`, argument count, enclosing scope (the rule `HttpCallObservation` uses), span; in Python, `bound_in_expression` when a `lambda` parameter or comprehension target around the call binds the callee's name, and `deferred` when a `lambda` body or generator expression holds the call |
| `StringFact` | literal (escapes as written, except that an f-string's doubled-brace escapes are one brace, as Python reads them) · template (text/expression parts, expression source + span preserved for M05) · concatenation (flattened `+` chain) |
| `HttpCallObservation` | callee, method hint (never defaulted), URL as literal/template/dynamic, enclosing scope (function, method, top-level `const` bound to a function, object-literal property bound to a function outside any named scope whose identifier key no other declaration in the file bears, or the class for a class body; none at module scope or in an anonymous function), span |
| `RouteObservation` | declaration style, declared methods (empty = unstated), path verbatim, handler, span |
| `DependsFacts` | in Python, what a file says about `Depends(…)` (#318): the endpoints, the parameters and names that state a dependency, the `dependencies=` lists, what `dependency_overrides` replaces, and the functions that return one they define; no name is resolved |
| `Diagnostic` | severity, kind, structural-metadata message, span |

Spans are 1-based lines/columns (end column exclusive), matching the
`CheckoutButton.tsx:34` rendering the product promises. A column counts
characters (Unicode scalar values), not bytes: `é`, `日` and `😀` are one
column each. A language server counting UTF-16 units puts what follows `😀` one
further right. A UTF-8 byte order mark takes no column (#263). An
`HttpCallObservation` starts at the method name a member call invokes, not at
its receiver: `api` on one line and `.get(url)` on the next is a request on
the `.get` line, whether behind `await`, through `client.api.v2`, with type
arguments or with `?.` (#168). A call to a plain name (`fetch(…)`,
`axios({…})`) starts at that name, however many lines its arguments take.
`CallSite` spans still cover the whole call expression. Paths are validated
with the domain model's rules — absolute paths and `..` are rejected at the
API boundary, so a machine layout cannot enter persisted results.

## Supported Python syntax (M02)

Imports (`import x`, `import x as y`, `from m import a`, aliases, relative
`.`/`..`, wildcard) · functions and `async def` · classes and methods · nested
functions · module-scope variables · decorators (recorded as observations) ·
calls `foo()` / `obj.foo()` / `pkg.mod.fn()` / `ClassName()` · string literals
including triple-quoted · f-strings with substitution structure · `+`
concatenation chains · HTTP-shaped calls (`requests`/`httpx`/`session`/
`client`/`http`/`aiohttp` verbs, plus any receiver with a path-like argument) ·
route declarations (verb decorators, `@app.route` and FastAPI's
`@router.api_route` with `methods=[…]`, the path positional or by its own
keyword — `rule=` for `route`, `path=` for a verb decorator or `api_route` —
`path()`/`re_path()` URL-conf entries). In a file that imports flask-restx, a
`@ns.route` on a class is one route for each URL it states, with the methods the
class defines functions for (#326).

Where a route path, URL-conf pattern, router or mount prefix, or request URL
is read, adjacent literals (`"/api/a/" "b"`) are the one string Python joins
them into; a piece that is an f-string makes the whole a template with its
substitutions (#195). An f-string's text parts are the text Python builds:
a doubled brace is one brace, and a substitution's source loses exactly
its own outer braces, so `{x:>{10}}` keeps `x:>{10}` (#216). A `methods=`
list with any element that is not one string literal naming an HTTP method
is unknown as a whole, not read for the elements it can (#196). A router or
mount prefix written as an f-string with a substitution is unresolved, never
read as its text without the substitution.

### Python-specific decisions

- **No invented exports.** Python has no export statement, so symbols are
  `ExportStatus::NotApplicable` rather than `NotExported` — claiming the latter
  would assert something the source never said. A module that declares
  `__all__` is different: that is a real export list, and the names in it are
  marked `Exported`. A leading underscore stays a naming convention, visible in
  the symbol's own name, and is not reinterpreted as visibility.
- **`type X = …` declares a variable.** The name is one that other modules import,
  like `X = …` (#318).
- **Instantiation is a call.** `ClassName()` is recorded with `is_new = false`;
  Python has no `new`, and knowing whether a name is a class requires
  resolution.
- **Decorators are not descended into.** A decorator's arguments are captured
  by the `RouteObservation` it produces. Walking into them would additionally
  register `@app.get("/orders")` as an outbound HTTP client call, giving every
  FastAPI application phantom requests — the same reasoning that keeps import
  specifiers out of `strings`.

## Route observations, and what they are not

A `RouteObservation` says: *this file contains syntax declaring a route of this
shape.* It does not say the route is reachable, that the framework is mounted,
that the handler is the one that runs, or that anything calls it. It is never
an edge. Matching routes to calls is M04; canonicalising paths is M03.

`RouteDeclarationStyle` names the **syntax matched**, not a framework —
`VerbDecorator`, `RouteDecorator`, `UrlConfEntry`. That was a correction forced
by evidence: running the extractor over Flask's own repository produced twenty
routes labelled "FastAPI", because Flask 2.x supports `@app.get(...)` with
identical syntax — one of them `@app.get("/result/<id>")`, carrying Flask's
dialect under a FastAPI label. M03 should therefore canonicalise from the path
syntax itself (`{id}` vs `<int:id>` vs `:id` are distinguishable directly),
not from a framework label the parser cannot honestly supply.

Declared methods are a **list**, because Flask genuinely declares sets
(`methods=["GET", "POST"]`). An empty list means the source did not state a
method — it is never defaulted to GET, since Flask's implicit GET is framework
semantics, i.e. inference.

## Supported TypeScript/TSX syntax (M01)

Imports (default, namespace, named, aliased, type-only, side-effect, mixed) ·
function/generator declarations (+`async`) · classes and methods · interfaces ·
type aliases · enums · module-scope `const`/`let`/`var` · export forms
(inline, `export {…}` clauses, `export default` incl. anonymous expressions) ·
call sites `foo()` / `a.b.c()` / `new Foo()` · string literals · template
literals with substitution structure · `+` concatenation chains · HTTP-shaped
calls (the global `fetch`, `axios.*`, known client verbs, any receiver bound by an
import to axios's default or namespace export — `import Axios from 'axios'` —
whatever its local name, an axios instance the file creates, called through a
method or itself, path-like heuristic).

An `export { a as b }` clause exports the name `b`, not `a` (#193). `b` is
recorded as a symbol of its own, `exported`, with the kind, span and value of
`a`'s module-scope declaration, which keeps the export status its own
declaration and other clauses give it; the shared span is how a later stage
finds the declaration behind the alias. So `parse --json` lists the
declaration twice, once under each name, and its `symbols` count includes
the alias. `export { a as default }` marks `a`
`default-exported`, as `export default a` does. Nothing is recorded for an
alias of a name the module does not declare (an imported one, say), for an
alias the module already declares under that name, or for an alias written as
a string (`export { a as "b-c" }`). `export { a as b } from "./m"` declares
nothing and stays the forwarding import it is, with `b` as the bound name.

`fetch(…)` is observed only when it is the global Fetch API. A binding named
`fetch` in scope at the call shadows it, and the call is not observed: a
module-level function, variable or class (including a `var` in a top-level
block, which hoists to the module), a parameter, a local, or an import whose
*local* name is `fetch` (`{ request as fetch }`, `* as fetch`,
`import fetch from './lib/fetch'`, `import fetch = require(…)`) (#177).
One exception: `fetch` bound to a Fetch API library — `node-fetch`,
`cross-fetch`, `isomorphic-fetch`, `isomorphic-unfetch`, `unfetch`, `undici`
or `whatwg-fetch`, by `import fetch from …`, `import { fetch } from …`,
`import fetch = require(…)` or `const fetch = require(…)` — sends real
requests and is observed, but without the GET default, which only the global
`fetch` carries. A parameter named `fetch`, such as SvelteKit's
`load({ fetch })`, stays unobserved: nothing in the file says what the caller
passes.

An import is read by the names it binds, never by its text, so
`import { fetcher } from './lib/fetch'`, `import 'isomorphic-fetch'`,
`{ fetch as fetchJson }` and a type-only `import type { fetch }` shadow
nothing (#194). `window.fetch(…)`, `globalThis.fetch(…)` and
`self.fetch(…)` are the same global and are observed like `fetch(…)`, unless
the file binds `window`, `globalThis` or `self` itself (#215). Only that
plain member form is read: `(window as any).fetch(…)`, `window['fetch'](…)`
and `globalThis.window.fetch(…)` are not observed.

The Fetch API upper-cases only `delete`, `get`, `head`, `options`, `post` and
`put`. `fetch(url, { method: 'patch' })` sends the method `patch`, which is not
`PATCH` and which servers refuse, so its method is unknown (#264). Axios
upper-cases every name, so there `'patch'` is `PATCH`.

## Error tolerance

tree-sitter yields a tree for any input. Error regions become structured
diagnostics (capped at 25/file, then a `Truncated` marker); extraction
continues on well-formed regions (`CompleteWithErrors`). Unreadable and
non-UTF-8 files yield `Failed` with a diagnostic. So does a Python file that
could overflow the grammar's scanner, which would end the process (#258): one
with a quote in it that is indented to more than 510 different widths, or to
more than 383 when it has many quotes. **No file can abort a repository walk**, and diagnostic messages carry structural metadata only —
never source text (RULE 015).

## Known limitations (deliberate)

**Python (M02)**

- Route recognition requires a recognisable receiver (`app`, `router`, `api`,
  `blueprint`, `bp`, `*_app`, `*_router`) or the `.route` form; a route
  registered on an unusually named object is not observed.
- Django `path(prefix, view)` with a non-literal pattern is not recorded — the
  pattern is not observable, and recording it would be a guess.
- Class-based Django views record the callable as written
  (`LegacyView.as_view`); resolving it is later work.
- `path("api/", include(...))` is recorded as a `UrlConfInclusion`, not a
  route: `include` is not a view. Spreads into the module-level `urlpatterns`
  are recorded the same way, with an empty prefix ([urlconf.md](../resolver/urlconf.md)).
- Test-client calls (`self.client.get("/x")`, `factory.post("/y")`) are
  observed as HTTP, because syntactically they are HTTP requests. This inflates
  observation counts in test-heavy repositories; distinguishing test from
  production traffic needs context M02 does not have.
- A receiver named like a client (`session`, `client`, `http`, …) is evidence
  of a request only when its argument could be a URL. A string literal with no
  `/` (`request.session.get("uid")`) is a dictionary key or a path relative to
  an unseen base URL, and is not observed. Nor is the row that SQLAlchemy's
  `session.get(Order, 1)` reads: a class name with an identity after it (#343).
  `session.get(self.model, id)`, `session.delete(order)` and `client.get(Order, 1)`
  are still observed, because their first argument may be a URL in a variable.
- Any other receiver is observed when its literal argument starts with `/` or
  a scheme, which a dictionary key can also do (`stream.get("/Subtype")` in a
  PDF dictionary). The parser records it, because one file does not say what
  the receiver is. The resolver leaves it out when it can follow the receiver to
  something known to send no request, such as a `Map`
  ([client-bases.md](../resolver/client-bases.md#what-is-not-a-request)).
- Decorator arguments other than the route path are not extracted.
- Tuple/attribute assignment targets are not recorded as symbols.
- `async` is detected on the definition; `functools.wraps`-style indirection is
  not followed.

**TypeScript (M01)**

- Arrow functions bound to `const` are recorded as `Variable`, not `Function`.
- Destructuring declarations are not recorded as symbols.
- Local (non-module-scope) variables are not recorded.
- Individual strings inside a concatenation chain live in the chain fact only.
- The grammar (tree-sitter-typescript 0.23) trips on some advanced type-level
  syntax (call-signature overloads with defaulted tuple type params,
  `typeof import(…)`); those regions become diagnostics and the rest of the
  file is still extracted — observed on real repositories, behaviour as
  designed.
- Sequential file processing; parallelism arrives when a milestone measures
  the need.

## What M01 does NOT do

No symbol resolution, no route matching, no URL evaluation (template
structure is preserved for M05, not evaluated), no ORM analysis, no graph
edges, no LSP, no Python.
