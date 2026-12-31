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

The value must be a literal or template whose text begins a URL path. On a client
known by its name or binding, as `api` is in `api.request({ url: 'orders' })`, it
may be any that is not empty (#343). A method
comes from a literal `method` property, or failing that from a callee named for
a verb; `.get({url})` is a GET because that is what it says.

**The function given the object has to send it** (#300). `analytics.track({ url
})` counts an address and `menu.push({ url })` keeps one for a link; neither
requests it. What the function does is read from the first of these that says:

1. What it is bound to. An axios instance sends. A mock library (`msw`, `nock`,
   `fetch-mock`, `axios-mock-adapter` and the like), or a Cypress command not
   named for sending one as `cy.request` is, answers requests and sends none, and the same
   holds for its positional form, `http.get('/orders', resolver)`. Such a call is
   not observed. Nor is one of `expect`, `assert`, `JSON` or `console`, nor one
   whose object has a `handler`, which declares a route.
2. What it is called: a verb, or a name with a word such as `request`, `fetch`,
   `ajax`, `api`, `client` or `query`, unless the name says something else first
   (`logRequest`, `trackApi`). A name that says nothing is read by what it holds:
   `run` in `const { run } = useRequest()`, or an import of `request` under
   another name.
3. Whether the object states a `method`, unless the name says something else.
4. Its own code, when the project declares it. It sends when it passes the
   object, or its `url` or `endpoint`, to a function that sends by these same
   rules, directly or through other functions of the project: `useTable({ url })`
   is a request when `useTable` calls `axios.get(options.url)`. The URL is
   followed through names, `new URL(…)`, `new Request(…)`, text built from it and
   calls that take it, and by the argument it is passed in. Passing the object
   as the body of a request to another address, or its URL in a query string, is
   not that.

Which function is called is decided by name, because `this.transport.send({ url
})` may reach it through a class, a parameter, a hook or a factory. A plain name
is the declaration or the import that binds it, or any function written in what
made it, `const send = makeSender()`. A method is one of that name in the module
its object comes from, or in the caller's own; else in the nearest modules those
import, up to four imports away; else anywhere in the project, for an interface
or a plugin that no import links to its caller. Where several have the name at
that distance, every one must send. An object that a package made, or that the
browser provides, calls no function of the project but one it was given.

When none of them says that the function sends, the call is still observed, and
refused as `SenderUnknown` where a route fits it ([matching.md](matching.md)).
Its function is not taken for a client wrapper. Neither is one around a call that
only looks like a request, `cache.get('/orders')` on a `Map`
([client-bases.md](client-bases.md#what-is-not-a-request)).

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
  variable, import binding, or another object's function. The keys around it are
  not part of a function's name, so `api.users.list` and `api.orders.list` would
  both be `api.list`. A member of a class does not count: its name says the
  class.

A function that something contains is named by it:
`UsersService.createUser`, `store.fetchIcons`, `CheckoutButton.onSubmit`
([ADR-0025](../adr/ADR-0025-a-declaration-is-named-by-what-contains-it.md)).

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
| a variable holding what a function of the project returns: `Api.getInstance()`, `createApi()` | that member of what every `return` gives |

Each step of a longer chain is read the same way, so `api.orders.list()`
follows `const api = { orders }` to `orders`. The variable is one at the top
level of its module. Type assertions and `Object.freeze(…)` are looked through,
and `client?.get()` is read as `client.get()`.

A receiver may have more than one value. The call is followed when each of
them is one of the above and all lead to the same function; `null`,
`undefined` and `false` are left out, since nothing is called on them:

- `a ?? new Api()`, `a || new Api()`, `on ? new Api() : null` and
  `on && new Api()`;
- a `let` or `var`, by its first value and every one the file assigns to it
  with `=`, `??=` or `||=`: `let api; api = new Api()`;
- a class field, by the value it is declared with and every one the class
  assigns to it: `constructor() { this.orders = new Orders() }`;
- a function, by each `return` in its body. It is a function at the top level
  of its module, a static method, or a getter, and neither `async` nor a
  generator. A function or a `const` declared directly in its body is read
  where it is returned (`function make() { function load() {…} return { load }
  }`).

One case rests on a declared type. Where some of what a function returns
cannot be read, as in `return cached() ?? new Api()`, the rest is an instance
of one class, and the function's return type names that class, the call is
followed to it. The edge's evidence says so: ``assumes the unread value
`cached()` that `getApi` in web/api.ts returns is the declared `Api` ``. A
call's arguments are left out of it.

A member that an object literal or a declared function lacks is also known
when one statement at the module's top level gives it, `const api = {};
api.list = list`, and nothing else in the file assigns to it.

## What refuses

- A member call on any other receiver: what a library's function returned
  (`axios.create()`, `reactive({…})`, `Object.assign({}, api)`,
  `container.resolve(Api)`) or a wrapper that returns its argument
  (`withAuth({…})`), a function, `this`, or a parameter.
- A receiver with a value that cannot be read, or with two that lead to
  different functions: `globalThis.api ?? new Api()`,
  `on ? new Api() : mock`, a `let` the file also gives another value, a field
  the constructor sets from a parameter or that a class it extends declares or
  assigns too.
- A member the receiver does not have, a class field holding a function, and
  a member that may be replaced: by a later spread or a computed key, or by an
  assignment written as `api.get = other`, in the file that declares the
  receiver or the file that calls it, or as `this.get = other` in the class. `api[key] = other`, `(api as any).get =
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
- A plain call to a name declared twice in one place, such as two
  `function load()` of a module: which of them runs is not known. A method of the
  name in a class is not one of them, and `PrivateService.createUser()` reaches
  that class's method whatever other class has one (#301). A function declared in
  a module-level callback counts only for calls made in that callback.
- A call to a function declared inside the named function that makes it. It hides
  a function of the module with its name, and is not followed itself.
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

- one kept on a global across reloads:
  `const api = globalThis.api ?? new Api()`;
- an object a wrapper or a library returns: `reactive({ load })`,
  `Object.assign({}, { load })`, `withAuth({ load })`, `container.resolve(Api)`;
- one with a spread of something unread after the member:
  `{ load, ...createCrud() }`;
- a method the constructor wraps: `this.load = debounce(this.load.bind(this))`;
- a function a factory holds as a value, `const load = () => …`, which the
  graph has no node for: its requests are the factory's;
- an instance held by a local inside a function;
- a call on a call, `Api.getInstance().load()`;
- a module loaded with `require`, and a computed member, `api['get']()`.

Some replacements of a member are not seen, and the edge still names the
member as declared: an assignment in a third file, neither the receiver's nor
the caller's; one through another name for the object (`const alias = api;
alias.get = other`), through `this` in an object literal's own method, or by
destructuring (`[api.get] = [other]`); and `delete api.get`,
`Object.defineProperty(api, …)` and `Object.assign(api, …)`, which in a
constructor is `Object.assign(this, …)`; and one on what a call returns,
`Api.getInstance().get = other`.

A route registered with a named handler — `router.get('/items', handleItems)` —
is still indistinguishable from a client call with a configuration argument.
Only an inline handler marks a registration, and only for a receiver that is
not a known HTTP client, because Node's `http.get(url, callback)` is a real
request.
