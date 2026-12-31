# The `--json` output contract

**Schema:** [`cartograph-output-1.3.schema.json`](cartograph-output-1.3.schema.json)
· **Version:** `1.3` · **Since:** M09 / v0.1.0

**With `--exclude-tests`:**
[`cartograph-output-1.4.schema.json`](cartograph-output-1.4.schema.json)
· **Version:** `1.4`. See [Versioning](#versioning).

**A `trace` cut short by `--max-paths` or `--exclude-tests`, a `trace` or `blast`
over a tree that was not read in full, or a `diff` with a parse problem in
either tree:**
[`cartograph-output-1.5.schema.json`](cartograph-output-1.5.schema.json)
· **Version:** `1.5`. See [Versioning](#versioning).

**A document whose `summary` says what the analysis passed over, and every
`symbols` document:**
[`cartograph-output-1.6.schema.json`](cartograph-output-1.6.schema.json)
· **Version:** `1.6`. See [Versioning](#versioning).

**A document that says what was held back from the graph:**
[`cartograph-output-1.7.schema.json`](cartograph-output-1.7.schema.json)
· **Version:** `1.7`. See [Versioning](#versioning).

**A document with a relationship that rests on a default:**
[`cartograph-output-1.8.schema.json`](cartograph-output-1.8.schema.json)
· **Version:** `1.8`. See [Versioning](#versioning).

`--json` is the integration boundary. Anything that consumes a Cartograph graph
without parsing terminal prose — an editor plugin, a CI check, a future desktop
client or MCP server — reads this shape. Those consumers cannot be updated in
lockstep with the analyser, so the contract is versioned and the schema file is
**executed** by `crates/cartograph-cli/tests/schema.rs` rather than merely
described. The document and the program cannot disagree without a test failing.

The schema 1.3 diff also allows the changed field token
`http-contract`. It compares canonical methods and paths independently
of the line numbers in the evidence. The match report adds parse diagnostics,
test path counts, a calibration flag, and a flag for unresolved candidate
mounts. The [CLI reference](../development/cli.md) explains the fields.

## Versioning

`schema_version` is present in every document but one: `version --json`,
which describes the binary rather than an analysis. See
[The `version` document](#the-version-document).

- **Minor** (`1.0` → `1.1`) adds fields or enum members and changes nothing
  already there. A consumer written against an earlier minor can ignore what
  it does not know, and keeps working. An added field may be required where
  it appears in the new minor's documents: every 1.3 document that describes
  a repository (every success document) has
  `repository.skipped_directories` and
  `repository.read_build_named_directories`, and every 1.3 `diff` result has
  `skipped`. An error document has no `repository` and no `result`, so it
  carries none of them. Each schema file pins its own `schema_version`, so a validator uses
  the file for the version it reads.
- **Major** (`1.0` → `2.0`) for anything a consumer could break on: a removed
  field, a renamed field, a changed type or meaning.

Every version so far has been additive. `1.1` added the `blast` command and
`1.2` the `diff` command. `1.3` added the build-named directories discovery
skipped, `repository.skipped_directories`, and the ones it read because they
hold source, `repository.read_build_named_directories`; the `diff` result's
`skipped` carries both trees' skipped lists.

`1.4` adds what `--exclude-tests` left out (#164): `summary.excluded_tests`
in `trace`, `blast` and `diff` documents, and `excluded_tests` in the `diff`
result with one count per tree, `before` and `after`. Both are optional and
appear only when the flag is given, and **only a document that carries them
declares `1.4`**. A document produced without the flag is byte-for-byte what
it was and still declares `1.3`, so every existing consumer, and the frozen
`match` payload the M07 benchmark reads, sees no change; a document is
validated against the schema file for the version it declares.

```jsonc
"excluded_tests": {
  "rule": "path-test/1",       // test paths are recognised by name alone
  "edges": 12,                 // relationships whose source is in a test path
  "http_call_edges": 3,        // of those, http-call
  "client_call_edges": 0,      // of those, calls into a client wrapper
  "orm_edges": 9,              // of those, orm-access and queries
  "nodes": 7,                  // artefacts left with no relationship
  "client_calls": 3            // client calls in test paths, with their decisions
}
```

Every other count in the document already excludes what is listed here. The
rule is a naming convention, so a test named otherwise is still counted; the
[CLI reference](../development/cli.md#leaving-test-code-out) says exactly what
is left out.

`1.5` lets a `trace` result say where it stopped looking for a reason other
than the graph. When `--max-paths` cut the walk (#197) the result carries
`"truncated": true` and `max_paths`, the limit; a step where `--exclude-tests`
left out every relationship its node is the source of has
`"stop": "excluded-tests"` (#206), as does the result itself when the walk
could not leave its start for that reason. Before 1.5 such a step said
`chain-end`, which claims the chain ends in the code. As with 1.4, **only a
trace document that carries one of these declares `1.5`**; every other
document is byte-for-byte what it was and declares `1.3` or `1.4`.

`1.5` also adds each tree's parse problems to the `diff` result, as `parsing`
(#179). The envelope's `summary.files_failed` and `diagnostics` describe the
after tree, so a file the before tree could not parse was reported nowhere.
`parsing` is present whenever either tree has a parse problem, and a `diff`
document declares `1.5` only when it carries it; a diff of two clean trees still
declares `1.3`, or `1.4` with `--exclude-tests`. `1.5` keeps `1.4`'s optional
`excluded_tests`.

```jsonc
"parsing": {
  "before": {
    "files_failed": 1,         // files this tree could not parse at all
    "diagnostics": [           // the envelope's diagnostics shape
      { "file": "broken.py", "severity": "error", "kind": "NotUtf8",
        "message": "file is not valid UTF-8" }
    ]
  },
  "after": { "files_failed": 0, "diagnostics": [] }  // as the envelope's
}
```

A file a tree could not parse is missing from that side of the comparison,
so an empty diff is not evidence that nothing changed in it.

`1.5` also adds `"incomplete": true` to the `trace`, `blast` and `diff` results
when something under a path given was found and not read: a file that could not
be parsed at all, a directory that could not be listed, or source under a name
that is not valid UTF-8 (#256, #270, #271). What it holds is not in the graph,
so nothing the result leaves out is a finding: not `reaches_table: false`, not
a `chain-end`, not an empty `reached`, not an empty diff. Each path is in
`diagnostics`, or in `result.parsing` for the before tree. The key is absent
otherwise, never `false`. A `trace` or `blast` document that carries it
declares `1.5`; a `diff` that carries it always has `parsing` too. A
recoverable diagnostic does not set it.

`1.6` says what the analysis passed over, in the `summary` of the `summary`,
`trace`, `blast` and `symbols` documents:

```jsonc
"summary": {
  "ambiguous": 0,                            // client calls, as before
  "orm_ambiguous": 1,                        // model names two classes share, all refused (#302)
  "unsupported_files": { "js": 3, "vue": 1 } // source Cartograph does not read, by extension (#303)
}
```

Each key is present only when there is something to say, and **only a document
that carries one declares `1.6`**. With nothing passed over, a document is
byte-for-byte what it was. `orm_ambiguous` is not part of `ambiguous` or
`refused`, which count client calls. `unsupported_files` is not a failed read:
`incomplete` is not set for it and `--strict` passes.
[The CLI reference](../development/cli.md#what-is-analysed) says which files
are counted. The `match` payload is frozen and the `diff` summary is unchanged,
so neither carries these keys; `match` lists the refused names in its own
`orm_ambiguous`.

`1.6` also adds the [`symbols` command](#the-symbols-result) (#305). No earlier
version knows its name, so its documents, and its errors, always declare `1.6`
or, with a key of `1.7`, that.

`1.7` says what was seen and held back, so that an answer built from the graph
alone is not taken for the whole of it:

```jsonc
// blast: requests that were refused and may reach the target or a dependent (#317)
"refused": [
  { "file": "web/orders.ts", "line": 2, "observation": "GET /{*}/api/orders",
    "status": "unsupported", "reason": "ClientPrefixUnresolved",
    "may_reach": ["list_orders"] }
]
// blast: the models that name the target table, when more than one does or the only one was refused (#327)
"named_by": [
  { "model": "CrmUser", "file": "crm/models.py", "line": 6 },
  { "model": "ShopUser", "file": "shop/models.py", "line": 6 }
]
// diff: on an entry of `removed` the later tree may still have (#322)
"unproved": { "reason": "refused-request",   // or syntax-errors, refused-model
              "detail": "the request was refused: web/orders.ts:2 …" }
// summary: view sets on a Django REST Framework router, which is not read (#320)
"unread_routers": 2
```

`refused` is a reason to look, not a relationship: what is known of the request
fits the route, and at least one segment written in both is the same.
`named_by` says that `reached` may hold what depends on several tables: a table
is one artefact per name, and whether the models share a database is not read.
An entry with `"refused": true` is a model whose class name is not unique, so
what uses it is not in `reached`; it may be the only entry. `removed`
still holds every relationship only the earlier tree asserts; an entry with
`unproved` is one the text and Markdown forms list apart. Each key is present
only when there is something to say, and **only a document that carries one
declares `1.7`**.

`1.8` says which relationships hold only while a default of the code does
(#328, [ADR-0026](../adr/ADR-0026-a-stated-default-is-linked-at-lower-confidence.md)).
In `app.include_router(api, prefix=settings.API_V1_STR)` the settings class states
`"/api/v1"`, and a deployment may use another value:

```jsonc
// on an edge, on a candidate of a `match`, and on the facts of a `diff` entry
"prefix_defaults": [
  { "setting": "settings.API_V1_STR", "value": "/api/v1",
    "file": "app/core/config.py", "line": 18,
    "kind": "setting" }        // or environment-variable, attribute, argument
]
// blast: on an entry of `reached` whose route goes over such an edge
"rests_on_default": true
// summary, and the `totals` of a `match`: how many such edges there are
"default_prefix_edges": 5
```

A prefix put together from several defaults has an entry for each. `value` is what
the code states, never what a deployment sets: neither the environment nor an env file
is read. These edges are counted in `edges` and `http_call_edges` like any other. Each
key is present only when there is such an edge, or in a `match` such a candidate, and
**only a document that carries one declares `1.8`**. That includes `match`, whose
document is unchanged in every other project. A `diff` declares it for a default of
the before tree too, when an entry carries it.

## Shape

```jsonc
{
  "schema_version": "1.3",
  "command": "summary",            // summary | trace | blast | diff | parse | normalize | match | symbols (1.6)
  "repository": {
    "name": "my-app",              // the repository's own directory name
    "requested": ".",              // as typed; "<absolute>" for any rooted path
    "skipped_directories": [],     // build, dist, coverage, target not analysed; since 1.3
    "read_build_named_directories": []  // the same names, analysed: they hold source; since 1.3
  },
  "languages": { "typescript": 39, "tsx": 70, "python": 47 },
  "summary": { "files": 156, "edges": 663, /* … */ "duration_ms": 5300 },
  "nodes":  [ /* … */ ],
  "edges":  [ /* … */ ],
  "diagnostics": [ /* … */ ],
  "errors": [],                    // present and empty on success
  "result": { /* trace, blast, diff and symbols only */ }
}
```

`errors` is **always present** so a consumer checks one field unconditionally
rather than testing for the key. `result` is **omitted** rather than emitted
empty, so "this command produces no traces" is distinguishable from "this trace
found nothing".

### A run that fails before producing a graph

still emits JSON on stdout, so a consumer never has to decide whether to parse:

```json
{
  "schema_version": "1.3",
  "command": "trace",
  "errors": [
    {
      "code": "symbol-not-found",
      "message": "no symbol named `Nope` is in the graph",
      "hint": "…"
    }
  ]
}
```

`code` is a stable slug — see [exit codes](../development/cli.md#exit-codes) for
the corresponding process status.

## Nodes

| Field | Type | Meaning |
|---|---|---|
| `id` | integer | Stable **within one run**. Referenced by `edges[].source` / `.target`. |
| `kind` | enum | `file`, `module`, `class`, `function`, `method`, `route`, `table`, … |
| `name` | string | The symbol, route, model or table name. A function or class that something contains is named by it, `AuditRepo.create`, and the second of two with one full name is `handler#2` ([ADR-0025](../adr/ADR-0025-a-declaration-is-named-by-what-contains-it.md)). |
| `file` | string? | Repository-relative, forward slashes. Absent when the node has no location. |
| `line` | integer? | One-based. For a function or a class, the line that declares it: the `def` and not a decorator above it. An edge's `line` is where the claim was seen instead. |

Ids are **not** stable across runs or versions. Identity is
`(kind, name, file)` — see [ADR-0011](../adr/ADR-0011-node-identity-within-a-graph.md). Two
edges naming the same handler are part of one chain only if they share a node
id, which is why ids are exposed at all: no name-based encoding can express it.

Nodes and edges are emitted in id order, so two runs over the same tree produce
byte-identical output.

## Edges

Cartograph never stores `A → B`. Every edge carries the case for believing it,
and the domain model will not construct one without all four attributes.

| Field | Type | Meaning |
|---|---|---|
| `id` | integer | Stable within one run. |
| `source`, `target` | integer | Node ids. |
| `kind` | enum | `import`, `call`, `inherits`, `implements`, `references`, `http-call`, `orm-access`, `queries`. |
| `confidence` | number 0–1 | **Uncalibrated.** See below. |
| `provenance` | enum | Which analysis produced it. |
| `evidence` | string | A structural description of the observation. |
| `file`, `line` | string, integer | Where the claim was observed. |
| `prefix_defaults` | array? | The defaults the route's path rests on; absent when the code proves the path. Since `1.8`. |

### `confidence` is not a probability

It is an uncalibrated prior selected by evidence class — a few discrete values, not a
learned score. An edge with `prefix_defaults` has half the value it would have
without them. Across the M08 corpus, 79% of edges sit at exactly `0.80`,
and grouping by confidence is the same partition as grouping by evidence class.
Measured ECE is 0.18, **in the direction of under-confidence**, and the three
lowest bands have zero verified observations.

Do not threshold on it as if it were calibrated. Read
[the confidence policy](../benchmarks/m08-confidence-policy.md) before using
this field for a decision.

### `evidence` never contains source text

It is a structural description — `POST /api/orders matched POST /api/orders at
app/api/orders.py:12 (create_order); exact HTTP method; every path segment
static and equal` — built from file paths, line numbers, canonical routes and
grammar facts. For an edge with `prefix_defaults` it also names each setting and the
value the code states for it, which is part of the route's path. Source text is never placed into persisted evidence (RULE 015),
which is what makes a serialised graph safe to attach to a ticket.

### `provenance: "model-inference"` is not a language model

It denotes a statistical classifier over structural features. No language model
may propose, construct or modify graph structure — RULE 007 and
[ADR-0007](../adr/ADR-0007-no-llm-graph-construction.md). Nothing in the
supported subset currently emits it.

## Paths never name the machine

Every path in the document is repository-relative with forward slashes. There
is no absolute path anywhere, including in `repository`: an absolute path is a
fact about the laptop that ran the analysis, not about the repository, and
serialised output is meant to be shareable.

## The trace `result`

```jsonc
"result": {
  "symbol": "enqueueConnectionTest",
  "from":   { "id": 12, "kind": "function", "name": "…", "file": "…", "line": 834 },
  "steps": [
    {
      "edge": { /* a full edge, as above */ },
      "to":   { /* a full node */ },
      "next": [ /* further steps, recursively */ ],
      "stop": "chain-end",     // chain-end | max-depth | cycle | excluded-tests (1.5) — omitted if the walk continued
      "refusals": [ /* observations refused in the same file */ ]
    }
  ],
  "reaches_table": true,
  "max_depth": 10,
  "truncated": true,            // 1.5; present only when --max-paths cut the walk
  "max_paths": 1000,            // 1.5; present exactly when truncated is
  "incomplete": true            // 1.5; present only when something was not read
}
```

`steps` is a **tree**, not a list: a node with two outgoing edges has two steps
at the same level. `stop` is how a consumer distinguishes "the chain genuinely
ends here" from "we stopped looking" — never infer completeness from an empty
`next`. Only `chain-end` means the chain ends, and only as far as the tree was
read when the result has `incomplete`; `max-depth`, `cycle` and
`excluded-tests` each mean the walk stopped looking. `truncated` says the
whole tree is the start of a longer walk: the paths shown are the first
`max_paths`, in walk order, and a node may have fewer branches shown than it
has, so neither `reaches_table: false` nor a short branch is complete.

## The `symbols` `result`

```jsonc
"result": {
  "kind": "class",              // present only with --kind
  "symbols": [
    {
      "id": 4, "kind": "class", "name": "Order", "file": "shop/models.py", "line": 3,
      "query": "shop/models.py:Order"   // what `trace` and `blast` take to select it
    }
  ]
}
```

One entry for each node, or each node of the kind asked for, by kind, then
name, file and line. `query` is the shortest form that selects this symbol and
no other: its name, else `file:name`, else `kind:name`. The first of two with one
full name is asked for by its number, `Box.item#1`. It is absent when none
does, which takes two nodes of one kind whose shared name has a colon in it.

## The `version` document

`cartograph version --json` is the one exception to this contract. It has no
`schema_version` and no `command`, and none of the schema files describe it
(#208). The contract versions the shape of what an analysis found. The
`version` document holds nothing an analysis produces: it reports which
binary is running, so it has no analysis shape to version and no command
whose output it is:

```json
{
  "version": "0.1.0",
  "spec_version": "V3",
  "milestone": "M17",
  "commit": "f7bc3fe",
  "target": "x86_64-pc-windows-msvc"
}
```

| Field | Meaning |
|---|---|
| `version` | The released version of the binary, from Cargo. |
| `spec_version` | The frozen specification version the domain model implements. |
| `milestone` | The milestone whose scope the binary implements. |
| `commit` | The short commit the binary was built from, or `unknown` outside a git checkout. |
| `target` | The target triple the binary was compiled for. |

These five keys are all it holds, and
`crates/cartograph-cli/tests/cli.rs` checks this example against the binary.
A consumer that validates every `--json` document against a schema file, or
dispatches on `schema_version`, should treat `version` as its own shape.
`version --json` cannot fail in practice; if it did, the error would be
reported in the standard error envelope, with `command: "version"`.

## What an MCP answer says about unread files

The answers of `cartograph-mcp` are not this document: they are short, carry no
`schema_version`, and none of the schema files describe them. They do say, as
this one does, when part of a tree could not be read (#257). Each of `map`,
`trace`, `blast` and `diff` then has two keys, in front of the answer's own:

```jsonc
{
  "warning": "1 file or directory in this tree could not be read, so …",
  "parsing": {
    "files_failed": 1,             // as summary.files_failed
    "directories_not_listed": 0,   // nothing in them was analysed
    "diagnostics": [               // the shape above: one a path, at most ten
      { "file": "api/routes.py", "severity": "error", "kind": "NotUtf8",
        "message": "file is not valid UTF-8" }
    ],
    "diagnostics_omitted": 0       // the tree's other diagnostics
  }
}
```

- `parsing` is present when the tree has any parse problem. Paths that were
  not read come first in its list, before files that were read but hold a
  syntax error.
- `warning` is present only when something was not read at all. An empty
  `dependents`, or a relationship that is not shown, is then not evidence that
  there is none.
- A file with a syntax error is in `parsing` without a `warning`: it was read,
  as in the CLI, but a route or a call in the part the parser could not follow
  may be missing.
- In a `diff`, `parsing` holds one such block for each tree, `before` and
  `after`, whenever either has a problem, and `warning` names the tree. A
  `removed` count over a file the after tree could not parse is not a clean
  comparison.
- A symbol that is not found, or is ambiguous, is a tool error, which is text
  alone. The message names up to five of the paths that were not read, with the
  reason, and up to five of the files read only in part.

An answer over a tree with no parse problem has neither key.

`map`, `trace`, `blast` and `diff` can also carry `notes`, a list of sentences about
what the answer cannot show although every file was read:

- source files in a language Cartograph does not read, by extension (#303);
- client calls were found and no backend route was (#304);
- in `blast`, that an empty `dependents` does not prove there is none (#299), or
  that refused requests may add to it (#317);
- view sets on a Django REST Framework router, whose routes are not read (#320);
- that some of what is listed rests on a default a deployment may change (#328).

What rests on one is marked as in the `1.8` document: a hop of a `trace` and a
relationship of a `diff` have `prefix_defaults`, and a dependent in a `blast` has
`rests_on_default`.

The requests are listed in `refused`: in `blast` those of the `1.7` document
above, in `trace` those written in a file where the walk ended, at most three a
file. A `diff` counts in `unproved` how many of `removed` the after tree may
still have, and its `notes` say why (#322).

Beside its counts, a `diff` names the relationships, in
`removed_relationships`, `added_relationships` and `changed_relationships`
(#343). Each list holds at most 25; when there are more, a note says how many,
and `cartograph diff` lists them all. A list with nothing in it is absent.

```jsonc
"removed": 1,
"removed_relationships": [
  { "from": { "name": "loadOrders", "kind": "function", "file": "web/client.ts" },
    "to": { "name": "list_orders", "kind": "function", "file": "api/routes.py" },
    "kind": "http-call", "confidence": 0.78, "provenance": "RouteMatcher",
    "evidence": "…", "file": "web/client.ts", "line": 2 }
]
```

A removed one the after tree may still have carries `unproved`, as in the `1.7`
document, and comes after those without it. A changed one has `fields`, and the
evidence of each tree in `before` and `after`. An end has no line: the trees are
compared without it.

An argument a tool does not have is refused, with the arguments it takes:
`exclude_tests` is an option of the command line, and an answer that passed over
it would still count the tests (#343).

A not-found message says the first two as well, and why the name is absent when
the source has it. The key is absent when there is nothing to say.

## Stability of the per-stage commands

`parse`, `normalize` and `match` carry the same envelope, but their bodies
predate this contract and are consumed by the frozen M07 benchmark and M08
calibration dataset. Their `totals`, `graph`, `matches` and `orm` sections are
extended but never reshaped; `benchmarks/run_benchmark.py` reads those field
names directly, and renaming one would silently invalidate an accepted
measurement.

`match --exclude-tests` reports what it left out in `totals.excluded_tests`,
the object shown under [Versioning](#versioning), and declares `1.4`. Without
the flag `totals` has no such key, and the document is unchanged. Like the
rest of the `match` body, `totals.excluded_tests` is not covered by the
envelope schema files, 1.4 included: they describe the envelope, and the
`match` body sits outside them. This page and the CLI reference are its
contract.

A match refused as `UnreadRouteMayServe` has `unread_route`, the route that may
serve the request instead (#323): its `file` and `line`, its `path` as it is
written, and its `handler` when it names one. No other match has the key. In
`parse`, a route added by a call has the `style` `registration`.
