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

## What refuses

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

## Known limit

A route registered with a named handler — `router.get('/items', handleItems)` —
is still indistinguishable from a client call with a configuration argument.
Only an inline handler marks a registration, and only for a receiver that is
not a known HTTP client, because Node's `http.get(url, callback)` is a real
request.
