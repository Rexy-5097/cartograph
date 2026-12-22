# Client wrapper tracing

```text
ParseDagButton.tsx  ──Call──►  useDagParsing  ──Call──►  useDagParsingServiceReparseDagFile
                                                                      │
                                                                    Call
                                                                      ▼
                                                              reparseDagFile
                                                                      │
                                                    PUT /api/v2/parseDagFile/{file_token}
```

Added by the M07 remediation, decided in
[ADR-0012](../adr/ADR-0012-the-client-wrapper-is-a-node.md).

Real frontends do not write URLs at call sites. Every frontend in the M07
corpus reaches its backend through a generated or hand-written client, and only
the innermost file contains a URL. M07 measured the consequence: twelve of
1,458 `HttpCall` edges had a TypeScript client.

## What is recorded

**A request described by a configuration object** is an HTTP observation:

```ts
__request(OpenAPI, { method: 'POST', url: '/api/v2/pools' })
(options.client ?? client).get({ url: '/api/v1/items/' })
SupersetClient.get({ endpoint: '/api/v1/chart/' })
```

Only `url` and `endpoint` are read as the URL key. **`path` is not**: React
Router, Vue Router and every routing table in the corpus describe screens with
`{ path: "/orders" }`, and reading those would turn a frontend's own route
table into outbound requests — a larger false-positive class than the true
positives this finds.

The value must be a literal or template whose text begins a URL path. A method
comes from a literal `method` property, or failing that from a callee named for
a verb; `.get({url})` is a GET because that is what it says.

A request body is not a configuration object. In `axios.post('/orders', data)`
the URL and method are the call's own, even when `data` has `url` or `method`
keys (#173). A URL passed positionally is the request's URL whatever it is, a
variable included: in `axios.post(url, data, config)`, `axios.get(url, config)`
and `axios(url, config)` axios merges the call's own URL over the config's, and
the init of `fetch(url, init)` has no URL at all. So only a config-first call
such as `axios(config)` or `client.get({url})` has its URL read from an object.

An object's `method` is its last effective value, as JavaScript evaluates it:
`{...override, method: 'POST'}` is a POST, and so is `{method: 'GET', method:
'POST'}`. When a spread, a computed key or a non-literal value follows a stated
method, as in `fetch(url, {method: 'POST', ...override})`, the method cannot be
decided statically and none is recorded (#174), rather than the first literal
or the callee's verb. A computed key such as `[m]` may itself be `method`, so
it leaves the method undecided wherever it appears, unless a literal `method`
follows it.

**The function containing the request is the edge's source.** A generated
client wraps every request in a function that components import and call, and
that function is a `Function` node in its own right. So is a function kept in
an object literal outside any named function, such as a Zustand store's
`fetchIcons: async () => …`: it is named by its key, as the method shorthand
`fetchIcons() { … }` is, and recorded as a method. Two kinds of key name
nothing, and the request stays on the `File` node:

- a key that states no identifier: computed (`[key]`), numeric, or a string
  such as `'/api/items'`;
- a key another declaration in the file also bears: a function, class,
  method, class field, variable, import binding, or another object's property
  function. A function node is named by kind, name and file (ADR-0011), so
  naming the property would credit its request to that declaration, or merge
  two objects' `fetchIcons` into one node that cannot say which made a
  request.

A request at module scope, or in a function nothing names, also produces a
`File` node.

**Calls that reach such a function become `Call` edges**, with provenance
`static-import-resolution`. Callees are resolved through
[import resolution](imports.md), never matched by name. A call made through an
alias reaches the declaration under its own name: `fetchItems()` after
`import { loadItems as fetchItems }`, or through a module that writes
`export { loadItems as fetchItems }`, is a `Call` edge to `loadItems`, the
function whose body issues the request (#193).

**A member call reaches a member of its receiver.** `client.get(url)` on an
axios instance is not a call to a function of the module that happens to be
called `get` (#252). What `api.x()` calls is known when `api` is:

| `api` is | `api.x()` reaches |
|---|---|
| a namespace: `import * as api from "./api"`, or a name re-exported by `export * as api from "./api"` | what that module exports as `x` |
| a class | its static method `x`, or that of a class it extends |
| a variable holding `new Service()` | the class's method `x`, or that of a class it extends |
| a variable holding an object literal | the function written as `x` in it, or the one it names: `{ x }`, `{ x: load }`, `{ x: orders.list }`, `{ ...orders }` |
| a variable holding another of these by name | the same |

Each step of a longer chain is read the same way, so `api.orders.list()`
follows `const api = { orders }` to `orders`. The variable is one at the top
level of its module: a `const`, or a `let` or `var` that nothing in the file
reassigns. Type assertions and `Object.freeze(…)` are looked through, and
`client?.get()` is read as `client.get()`.

A member that an object literal or a declared function lacks is also known
when one statement at the module's top level gives it, `const api = {};
api.list = list`, and nothing else in the file assigns to it.

## What refuses

- A member call on any other receiver: what a call returned
  (`axios.create()`, a factory function), a function, a variable the file
  reassigns, `this`, or a parameter. So is a member the receiver does not
  have, a class field or a getter, and one that may be replaced: by a later
  spread or a computed key, or by an assignment written as `api.get = other`,
  in the file that declares the receiver or the file that calls it, or as
  `this.get = other` in the class. `api[key] = other`, `(api as any).get =
  other` and `api!.get = other` count as such. Rebinding a method to itself,
  `this.get = this.get.bind(this)`, replaces nothing, and an assignment to a
  parameter or a local that shares the receiver's name is to another object.
- A member call that takes more than 100 names to follow: an object literal
  of 110 spreads, say.
- A call whose name, or whose receiver's name, a parameter or a local hides
  where the call is made: `load()` in `function Page({ load }) { … }` is not
  the imported `load`.
- A call whose callee resolves to nothing, to a package, or ambiguously.
- A call whose enclosing function is unknown — an edge needs both ends.
- A call to a name declared more than once in its file, such as `createUser`
  in two service classes of one generated client. The graph names a function
  by kind, name and file (ADR-0011), so those declarations are one node, and
  the edge could not say which one the call reaches. A function declared
  inside another counts only for calls made inside that function, unless it
  makes calls of its own, which the graph would credit to the shared name.
- A call made in a class body, such as a field initialiser. The parser names
  the class as its scope, but a class makes no call, and a method elsewhere
  in the file that shares the class's name did not make this one.
- A call that reaches no request. This is **not a general call graph**: without
  that rule Airflow alone would contribute hundreds of thousands of edges,
  burying the few that matter.
- More than four call hops. Beyond that the path stops being something a
  reader could check by hand.

Python functions reach a model through helpers in the same way, and those
calls are resolved by the same discipline: see
[Python helper calls](python-calls.md).

## Known limits

A receiver is followed only when its value is written at the top level of a
module. These are true calls that get no edge:

- an object a factory function returns: `const api = createApi()`;
- a class field assigned in the constructor: `this.orders = new Orders()`;
- an instance held by a local inside a function, or by a `let` that is given
  it after its declaration;
- a module loaded with `require`, and a computed member, `api['get']()`.

Some replacements of a member are not seen, and the edge still names the
member as declared: an assignment in a third file, neither the receiver's nor
the caller's; one through another name for the object (`const alias = api;
alias.get = other`), through `this` in an object literal's own method, or by
destructuring (`[api.get] = [other]`); and `delete api.get`,
`Object.defineProperty(api, …)` and `Object.assign(api, …)`.

A route registered with a named handler — `router.get('/items', handleItems)` —
is still indistinguishable from a client call with a configuration argument.
Only an inline handler marks a registration, and only for a receiver that is
not a known HTTP client, because Node's `http.get(url, callback)` is a real
request.
