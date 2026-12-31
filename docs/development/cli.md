# The `cartograph` command line

The CLI is one of three clients of the same core graph API, beside the desktop
application, MAP, and the MCP server, `cartograph-mcp`. It holds no analysis
logic: every command composes library calls, and one shared pipeline runs the
same sequence for all of them, so two commands cannot report on
differently-built graphs.

Version 0.1.0. This page describes the commands in this tree. For the binary you
have, `cartograph --help` and `cartograph <command> --help` are authoritative.

---

## The questions

The surface is deliberately small. Each command answers one question a
developer actually asks.

| Question | Command |
|---|---|
| Can I analyse this repository? | `cartograph .` |
| What did Cartograph find? | `cartograph .` |
| Which names can I ask about? | `cartograph symbols` |
| Why does Cartograph believe a relationship exists? | `cartograph trace <symbol>` |
| What depends on this, across the stack? | `cartograph blast <symbol>` |
| What did a change do to the architecture? | `cartograph diff <before> <after>` |
| Can another tool consume the result? | `--json` on any of them |

`parse`, `normalize` and `match` expose the pipeline's individual stages and
are how the analyser itself is debugged and benchmarked.

---

## Commands

### `cartograph <path>`

Analyses a repository and prints a summary.

```bash
cartograph .
cartograph /path/to/repo
cartograph src/api.ts        # a single file also works
```

The summary is organised as **observed → resolved → refused**, and those words
are used precisely:

- **observed** — the source says this. A route declaration; a call site that
  looks like HTTP. A syntactic fact, not a relationship.
- **resolved** — the resolver determined this from the observations. A model
  that resolved to a table; a call that matched a route.
- **refused** — the resolver declined to claim a relationship, because the
  candidates were ambiguous or absent, or the call could not be linked safely
  (not comparable, or its route not known to be served there). `ambiguous
  models` counts the ORM model names that more than one class has; none of those
  classes is in the graph, and `cartograph match` names their files (#302).

Refusals are printed at the same weight as results. A tool that shows its
successes prominently and its refusals in small type is misrepresenting its own
reliability.

The summary never uses the word *verified*. Confidence values are the
specification's uncalibrated priors, not measured probabilities — see
[the confidence policy](../benchmarks/m08-confidence-policy.md).

It ends with the commands to run next, with names from this graph in them, so
the first `trace` and `blast` can be copied (#305). A name a shell would not
pass on unchanged is left as `<symbol>`, and an absolute path as `<path>`.

### `cartograph symbols [PATH]`

Lists the symbols in the graph: the names `trace` and `blast` accept (#305).

```bash
cartograph symbols
cartograph symbols ../repo --kind table
cartograph symbols --json
```

```text
CLASS (1)
  Order  models.py:3

FUNCTION (2)
  listOrders   web.ts:1
  list_orders  main.py:5

TABLE (1)
  orders
```

| Flag | Default | Meaning |
|---|---|---|
| `[PATH]` | `.` | Repository to analyse. |
| `--kind <KIND>` | every kind | List one kind: a kind token such as `table`, `class`, `function` or `file`. |
| `--exclude-tests` | off | List the graph without what test paths assert. See [Leaving test code out](#leaving-test-code-out). |

Each name is written the way that selects it and nothing else, so it can be
used as it stands: `Order` when one symbol has the name, and
`shop/models.py:Order` or `table:Order` when several do. A symbol that no
relationship touches cannot be traced, so it is not listed. `--json` puts the
list in `result.symbols` and declares schema `1.6`.

### `cartograph trace <symbol>`

Follows one symbol's relationships across the stack, walking the graph outward
and reporting each hop with its confidence, provenance, evidence and location.

```bash
cartograph trace CheckoutButton
cartograph trace --path ../repo CheckoutButton
cartograph trace 'app/api/orders.py:create_order'    # qualified by file
cartograph trace 'table:Customer'                    # qualified by kind
cartograph trace CheckoutButton --max-depth 3
cartograph trace CheckoutButton --max-paths 5000
cartograph trace CheckoutButton --json
cartograph trace CheckoutButton --exclude-tests
```

| Flag | Default | Meaning |
|---|---|---|
| `--path <PATH>` | `.` | Repository to analyse. |
| `--max-depth <N>` | `10` | Hops to follow before stopping. At most `500`; a larger value exits `2`. |
| `--max-paths <N>` | `1000` | Paths to report before stopping. At least `1`. |
| `--exclude-tests` | off | Take no step from a test path. See [Leaving test code out](#leaving-test-code-out). |

**Only symbols in the graph can be traced.** The graph holds the symbols that
take part in a resolved relationship. A function the parser saw but the
resolver connected to nothing is not in it, and naming one exits `5`; run
`cartograph symbols` to list the names that are. The error's hint says when it
knows why a name is missing: two model classes have it, so it was refused, or
the source declares it and no relationship touches it, each with the files.

**A method or a nested function is named by what contains it**:
`AuditRepo.create`, `create_app.index`. Any trailing part of the name finds it, so
`create` is enough when nothing else is called that. Of two with the same full
name, the second is `handler#2`, and `handler#1` asks for the first
([ADR-0025](../adr/ADR-0025-a-declaration-is-named-by-what-contains-it.md)).

**Ambiguity is not resolved by choosing.** If two symbols share a name, both are
listed and the command exits `6`. Give more of the name, `AuditRepo.create`, or
qualify the name with its file to pick one — `file.py:name`. With a file, a name
that is some symbol's whole name is that symbol: beside `AuditRepo.create`,
`main.py:create` is the function of the module. The hint gives a query that selects
one of the listed symbols. The file part matches whole path segments from the right, so
`orders.py` and `api/orders.py` both select `app/api/orders.py`, and `ders.py`
selects nothing. It may be written with `/` or `\` and with a leading `./` or
`.\` — `.\api\orders.py:create_order`, as PowerShell and `cmd` complete
it, selects the same file as `api/orders.py:create_order` on every platform
(#207). A file's complete path selects that file, even where another's path ends
with it: with `models.py` and `shop/models.py`, `models.py:Order` is the first
(#305).

Some symbols have no file: a table found through an ORM model is named by its
model, not by a line of SQL. Qualify those with their kind instead —
`kind:name`, where the kind is the token `--json` reports for the node
(`table`, `class`, `function`, `route`, `env-var`, `external-service`, …). A
table named exactly like its model class (`db_table = "Customer"` on `class
Customer`) is `table:Customer`, and the class is `models.py:Customer` or
`class:Customer` (#205). A qualifier is read both ways at once, so in the rare
repository with an extensionless file named like a kind — `scripts/table` —
`table:Customer` can name two symbols; they are both listed, exit `6`, rather
than one reading being preferred. Kind tokens are lowercase and exact;
`Table:Customer` is read as a file and the not-found hint says so. The
ambiguity hint suggests the kind form whenever a listed candidate has no file,
and only an example that selects it; the MCP `trace` and `blast` tools add the
same advice to their ambiguity message.

A kind qualifier ends at the first colon and a file qualifier at the last, so
a name that contains a colon itself — a route such as `GET /users/:id` or
`GET /users/<int:uid>` — is selected as `route:GET /users/:id`. Such a name
cannot be qualified by file, because the file part would end at the name's own
colon; neither the bare name nor `file:name` reaches it, and the hint does not
offer the file form for it.

**A fork is labelled as a fork.** A node with two outgoing edges prints
`branch 1 of 2` and `branch 2 of 2`, because printing them in sequence would
read as one chain — `A → B → C` when the graph says `A → B` and `A → C`.

**A break is marked.** Where the chain stops, the output says why: no outgoing
edge, the depth limit, a cycle, or `--exclude-tests`. Where the chain stops in
a file that also contains refused observations, those are listed and labelled
as being in the same file rather than attributed to the symbol.

**A walk over a tree that was not read in full says so.** When a file could not
be parsed, a directory could not be listed, or a source name is not valid
UTF-8, a hop may be missing because it was never looked for. The text then ends
with an `Incomplete:` line that counts them by reason and names up to five of
each, and the sentence about a table not being reached says the analysis is
incomplete (#256). `--json` adds
`"incomplete": true` to the result and declares schema `1.5`; each path is in
`diagnostics`. A `chain-end` in such a document is the end of what was read. A
file with only a recoverable diagnostic was read, and does not count; see
[what strict mode keys on](#what-strict-mode-actually-keys-on). When a symbol is
not found, the hint names what was not read as well.

**The walk is bounded, and says when the bound cut it.** A node reached by two
routes is shown on both, so the number of paths — routes from the symbol to
where the walk stopped — grows with every branch: a module of 60 functions
that each call 8 others gave over a million lines at `--max-depth 6`, and no
answer within a minute at the default (#197). The walk
reports the first `--max-paths` of them, in the same order a full walk would,
and when more exist the text ends with `stopped after 1000 paths at
--max-paths` and `--json` adds `"truncated": true` and `"max_paths"` to the
result, declaring schema `1.5`. A walk with no more paths than the limit is
unchanged. `--max-depth` is capped at `500`: the walk keeps its own stack, but
every renderer of its tree nests once per hop, and a value past the cap exits
`2` rather than risking a crash. The MCP `trace` tool uses the same walk and
the same default path limit, reports a cut walk with the same two keys, and
refuses a `max_depth` that is not an integer from `0` to `500`, a string or
`null` included: only an absent one takes the default. The desktop trace uses
the same walk and limits too.

### `cartograph blast <symbol>`

Reports what depends on a symbol, across language boundaries: the inverse of
`trace`. It walks the graph *inward* to the named symbol, and lists everything
that can reach it through a dependency relationship, with the confidence of the
best-supported route and one representative route per artefact.

```bash
cartograph blast orders
cartograph blast --path ../repo Order
cartograph blast 'app/models.py:Order' --json
cartograph blast 'app/models.py:Order' --exclude-tests
```

| Flag | Default | Meaning |
|---|---|---|
| `--path <PATH>` | `.` | Repository to analyse. |
| `--exclude-tests` | off | No test file as a dependent or a step on a dependent's route. See [Leaving test code out](#leaving-test-code-out). |

A route's confidence is its **weakest step**, not the product of its steps
([ADR-0018](../adr/ADR-0018-blast-radius-confidence.md)). Naming, qualification
and ambiguity work exactly as for `trace`: a symbol not in the graph exits `5`,
and an ambiguous one lists its candidates and exits `6`.

A table is one artefact per name. When more than one model names it, `blast`
says so above the list, and which they are (#327):

```text
blast radius of Table users

  4 artefacts depend on it, up to 2 hops away

  `users` is named by 2 models: CrmUser (crm/models.py:6), ShopUser
  (shop/models.py:6). Whether they share one Base, one database and one schema
  is not read. If they do not, these are different tables, and some of what is
  listed depends on another `users`. To ask about one of them, name its model:
  `cartograph blast CrmUser`.
```

`--json` has them as `named_by`, and the MCP tool says it in `notes`.

A model is refused when two classes share its name, and what uses it is then not
listed. `blast` says so of every refused model that names the table, also when the
table is in the graph only by a subclass that shares it. When nothing puts the
table in the graph, the error says which models were refused.

Over a tree that was not read in full, `blast` ends with the same `Incomplete:`
line and `"incomplete": true` as `trace`, and an empty result reads `no
dependent was found, but the analysis is incomplete`. It still exits `0`.

### What an empty result means

`blast` that finds no dependent, and `trace` that reaches no table, report what
was found. Neither proves that there is nothing to find (#299).

Cartograph records a relationship when it can prove one, and a refusal when it
sees a request it cannot link. A use written in a form it does not read leaves
neither, so the output has nothing to show for it: a model passed to a
dependency-injection helper, a table named in a raw SQL string, a function
called through a variable. Before removing code because nothing was found to
use it, search for its name.

When the output knows of something that may hold the missing use, it says so
after the result:

- `1 request was refused, and may reach list_orders`: requests `blast` could not
  link, whose known path fits the endpoint, or one the target is used by (#317).
  Their base URL may come from the environment, for example. A request to a
  public host is not one of them: most go to another company's server;
- `3 requests in this project were refused, and none is known to fit it`: there
  are others, and `cartograph match` says why each was refused;
- `Incomplete:` a file or directory could not be read (#256);
- `Not read:` source files in a language Cartograph does not read (#303), or view
  sets on a Django REST Framework router, whose routes are not read (#320);
- `No backend routes were found`: there were client calls and nothing to match
  them with (#304);
- `Tests excluded:` relationships `--exclude-tests` left out;
- `Skipped:` a build-output directory was not analysed.

### Relationships that rest on a default

A route may be served behind a prefix that the code only gives a default, as in
`app.include_router(api, prefix=settings.API_V1_STR)` (#328). A request that fits the
route under that default is linked, at half the confidence, and every command says so:

- `match` prints a line under the route, `rests on a default: settings.API_V1_STR =
  "/api/v1" (app/core/config.py:18)`, and counts such edges below `HttpCall edges`;
- the summary counts them as `default prefixes`;
- `trace` names the setting in the evidence of the hop;
- `blast` marks a dependent `(default)` when its route goes over such an edge, and
  names each setting below the list;
- `diff` marks them `(default prefix)`, on the side where the relationship rests on
  one.

`--json` has them as `prefix_defaults`, and declares schema `1.8`. The environment and
env files are not read, so whether a deployment keeps the default is for you to know.
[Which prefixes are read](../resolver/routers.md#a-prefix-that-is-a-default) lists the
forms.

### `cartograph diff <before> <after>`

Compares two checked-out trees and reports what changed architecturally:
relationships added, removed and changed, and how many were unchanged.

Two equal requests in one function state one relationship. Deleting one of them,
or writing a third, is no difference; deleting the last one is a removal (#343).
A request that became equal to another one in the function is changed.

A relationship the later tree may still have is listed apart, as **no longer
proved**, with the reason (#322): the request is still there and was refused, a
second model now has the class's name, or a file has a syntax error it had not.
The later code has to show it: a request that was refused before as well, or a
model the function no longer names, explains nothing, and the relationship is
listed as removed. So is one in a file that had a syntax error before, when the
parser takes a new error for part of the old one.

```bash
# the commit this branch started from, beside this one
git worktree add --detach ../before "$(git merge-base main HEAD)"
cartograph diff ../before .
cartograph diff ../before . --json
cartograph diff ../before . --markdown
```

To review a branch, compare it with its **merge base**, as above, not with
`main`'s tip. Once `main` has moved on, its tip carries work the branch never
saw, and a diff against it reports that work as removed by the branch. The
pull-request review workflow does the same: it builds the binary from the
pull request's base commit but analyses the merge base of base and head as the
"before" tree, as GitHub's "Files changed" view does (#191).

| Flag | Meaning |
|---|---|
| `--json` | The comparison as a JSON document. |
| `--markdown` | The architecture review as Markdown, for a pull-request comment. This is what the pull-request review workflow posts. |
| `--exclude-tests` | Leave test code out of both trees before comparing them, so a test added or deleted is not reported. Each tree's count of what was left out is in every form. See [Leaving test code out](#leaving-test-code-out). |

It takes **two directories, not two revisions**. Cartograph has no Git
dependency, so the caller decides how the trees came to exist, and `git worktree
add` is the usual answer. The two analyses are matched by stable
`(kind, name, file)` identity, never by node id, so a relationship that merely
moved down its file is not reported as churn. A rename is reported as a removal
and an addition: matching renames would mean guessing from similarity.

It exits `0` whether or not anything changed. The counts, not the exit code,
say what changed.

Each tree's skipped build-output directories (see [What is analysed](#what-is-analysed))
are reported in every form. The text and Markdown forms also warn about a
directory one tree skipped and the other read: everything below it appears as
added or removed although no code changed. "Read" is checked against the files
the other tree analysed, so a directory present in one tree only, such as an
untracked `dist/` beside a fresh worktree, was read in neither and gets no
warning. The warning names five directories and counts the rest.

A file either tree could not parse is reported for that tree in every form,
because whatever it holds is missing from that side of the comparison. The
text and Markdown forms name each tree's unparsed files, five at most, with
the rest counted, and when nothing differs they call the comparison
incomplete rather than saying the trees agree. The same holds for a directory
that could not be listed and for source under a name that is not valid UTF-8
(#270, #271). `--json` marks all three with `"incomplete": true` in the
result. A file with only a
recoverable diagnostic was still read, so it is neither named nor counted
there. The `--json` document's `summary` and `diagnostics` are the
after tree's; `result.parsing` carries both trees' `files_failed` and
`diagnostics`, labelled `before` and `after`, whenever either tree has a parse
problem, and such a document declares schema `1.5`. With `--strict`, the
partial-analysis error counts each tree apart.

### `cartograph parse <path>`

Extracted syntactic facts and parse diagnostics. Observations only.

### `cartograph normalize <path>`

Each route and HTTP-call observation's raw form beside its canonical form.
Client calls are not matched against routes here.

### `cartograph match <path>`

Every match decision with its candidates, confidence and evidence, including
the refusals. This command's `--json` document is the input to the M07 benchmark
and the M08 calibration dataset, so its payload shape is frozen.

Under a request without a match, the text names the routes it may be one to, when they
are served behind a prefix that was not read (#328). The request must end with all that
is known of the path: the route's own, after the router's own prefix and those of the
inclusions within the unread one. That path is shown. A prefix in it that is only a
default, and all before it, is left out, and so is a blueprint's own prefix when what
registers it is not read, which may replace it. The line says why the prefix is not
known; three are named at most, and the rest counted:

```text
web/api.ts:4  UNKNOWN /beta/thing
    ↓ no matching route
      may be app/routers.py:24  GET /thing  → beta_thing  (`beta` is included with a prefix that is not known: settings.beta_prefix has no default)
```

This is a reason to look, and no link. `--json` does not have it, nor the line below a
route of an `UNSUPPORTED — RoutePrefixUnknown` request that says why its prefix is not
known, with the file and line that may change a setting.

| Flag | Default | Meaning |
|---|---|---|
| `--exclude-tests` | off | Leave out client calls observed in a test path, with their decisions, and every relationship whose source is in one. See [Leaving test code out](#leaving-test-code-out). |

### Leaving test code out

`match`, `blast`, `trace` and `diff` take `--exclude-tests`. Without it, every
command reports everything it read, exactly as before (#164).

**Test paths are recognised by name alone,** by the rule `path-test/1`, the
same rule the Explorer's test filter uses. A path is a test path when a folder
on it is named `test`, `tests`, `__tests__`, `e2e` or `testing`, or its file
name is `test_*.py`, `*_test.py`, `*_tests.py`, `conftest.py`, or
`*.test.*`/`*.spec.*` for `ts`, `tsx`, `js` and `jsx`. This is a naming
convention, not a detector: **a test named otherwise is still counted.**
Django's `tests.py` and a plain `test.py` do not match, nor do `fixtures/` or
`cypress/` folders. In the other direction, everything under a production
folder named `testing` or `e2e` is treated as test code.

**What is left out:**

- every relationship whose **source** is in a test path: an HTTP call made by
  a test, an ORM access from a test, a call from a test into a client wrapper,
  a model declared in a test file and its table;
- every artefact left with no relationship by that, as the graph never holds a
  symbol connected to nothing. Tracing or blasting such a symbol exits `5`,
  and the hint says the flag may be why;
- in `match`, the decision for each client call observed in a test path, and
  each ORM access listed from one.

Only the source decides. A route declared in a test path (rare) still receives
the production calls that match it; only the relationships leaving it go, so a
`trace` through it stops there and says the stop is the flag's: the text says
so in words, and `--json` gives that step `"stop": "excluded-tests"` rather
than `chain-end`, which would claim the chain ends in the code (#206). When the
flag left nothing out, no chain was cut and such a stop stays `chain-end`.
Declarations are counted as read: files, symbols, routes and ORM models are not
filtered.
Every other count describes what is shown.

**What the output says.** The text forms add one line, `Tests excluded`,
with the number of relationships and artefacts left out and the rule's name.
`match --json` adds `totals.excluded_tests`; `trace`, `blast` and `diff` add
`summary.excluded_tests`, and `diff` adds `result.excluded_tests` with both
trees' counts. Each holds `rule`, `edges`, `http_call_edges`,
`client_call_edges`, `orm_edges`, `nodes` and `client_calls`. A document
carrying them declares schema `1.4`; one produced without the flag is
unchanged and still declares `1.3`. A `trace` document with a stop of
`excluded-tests` declares `1.5`. See the
[JSON contract](../architecture/json-schema.md#versioning).

`diff --exclude-tests` filters both trees with the same rule, so the
comparison is between like and like, and the review notes the filter before
its counts. `--strict` is independent of the flag: it still keys on files
that could not be read, and the exclusion is reported in the same document.

### `cartograph version`

Release identity: version, specification version, milestone, the commit the
binary was built from, and its target triple. One `key value` pair per line, so
`grep` and `cut` work without a parser.

`version --json` prints the same five facts as one object with the keys
`version`, `spec_version`, `milestone`, `commit` and `target`, and nothing
else. It is the one `--json` document with no `schema_version` and no
`command`: it describes the binary, not an analysis, so the versioned output
contract does not cover it. See
[the JSON contract](../architecture/json-schema.md#the-version-document).

---

## What is analysed

Every command reads the same files, found the same way
(`crates/cartograph-pipeline/src/discovery.rs`):

- `.ts`, `.tsx`, `.mts`, `.cts`, `.py` and `.pyi` files, never through a
  symbolic link;
- never inside a hidden directory, `node_modules`, `__pycache__`,
  `site-packages`, `venv`, `migrations` or `cdk.out` (AWS CDK's cloud
  assembly, which holds a copy of each Lambda function), whatever it holds.

A `migrations` directory is generated by Django and Alembic, but a front end can
have a page of that name. One that holds, or may hold, a file of these kinds is
named in the summary, in `match` text, in the not-found hint of `trace` and
`blast`, and in the hint for a path with nothing to analyse (#343):

```text
  skipped         1 directory named migrations not analysed: web/migrations; nothing in a directory of that name is read
```

With `--json`, only an error document carries it, in its `hint`; no result does. The
text of a `trace` or `blast` that found its symbol does not repeat it.

Source in another language is not read, and the output says how much of it
there is, because a front end in plain JavaScript or Vue otherwise gives an
empty result with no reason (#303):

```text
  not read        3 .js, 1 .vue (language not supported)
```

Counted, by extension, are `.js`, `.jsx`, `.mjs`, `.cjs`, `.vue`, `.svelte` and
`.astro`, and the languages a web back end is often written in: `.cs`, `.go`,
`.java`, `.kt`, `.php`, `.rb` and `.rs`. Left out are files that are evidently
not the project's own source: configuration and build scripts
(`vite.config.js`, `karma.conf.js`, `gulpfile.js`), minified and bundled output
(`*.min.js`), JavaScript beside a TypeScript file of the same name, everything
under a folder named `vendor`, `vendored`, `vendors`, `third_party`,
`third-party`, `bower_components`, `jspm_packages` or `staticfiles`, and
everything in a directory that is never entered. The line is in the summary, in
`match`, `symbols`, `trace` and `blast` text, and in the not-found hint; the
summary, `symbols`, `trace` and `blast` documents carry
`summary.unsupported_files` (schema `1.6`). `match --json` does not, because its
payload is frozen, and neither does `diff`. An unread language is not a failed
read, so `--strict` passes.

When client calls were found and no backend route was, the text says so, once:
every call is then a `no-match`, and the reason is not the calls (#304).

A directory below the path given that cannot be listed, such as a database
volume a container created as another user, is skipped and named in a
warning on stderr; nothing in it is analysed, and the run goes on and exits
as it would have (issue #198). The warning shows at the default log level, in
text and `--json` runs alike; the operating system's reason shows only with
`-vv`. Because a route, model or caller in it is missing, a `no-match` or a
missing relationship near it is not a finding, so the result says so too:
the summary, `match`, `trace` and `blast` list the directory in
`diagnostics`, with severity `warning` and kind `UnlistableDirectory`, and
count it in `summary.diagnostics`; `trace` and `blast` text names it as well;
`diff` names it in its text and Markdown notes for either tree, since
everything below it looks removed or added; and `--strict` exits `7` on it, as
on a file that could not be read.

A file or directory whose name is not valid UTF-8, such as a latin-1 name from
an old archive, has no repository-relative path to report facts under, so it is
not analysed. It is reported in all the same places, as a diagnostic of kind
`NonUtf8Name` whose `file` has U+FFFD in place of what is not UTF-8 (#271).
Only a loss of source is reported: a file whose extension Cartograph reads, or
a directory with such a file somewhere below it. An image, a file in another
language, a hidden directory, or a directory whose only source is in a skipped
one such as `node_modules` is passed over silently, as it is under any other
name. The look below a directory stops at the first source file. A directory
is also reported when that look cannot rule source out: something below it
cannot be listed, or its first 100,000 entries hold no source and there are
more.

In `diff --json`, the top-level `summary` and `diagnostics` describe the
after tree. If either tree has a parse problem, a directory that could
not be listed or a source name that is not valid UTF-8, `result.parsing.before` and `result.parsing.after` report
each tree's `files_failed` count and `diagnostics` (schema `1.5`).
`parse` and `normalize` report such directories and names on a `Not read` line
in their text, through the warning, and through `--strict`; their `--json`
documents do not carry them. If the path given on the command line cannot be
listed, the command fails with `invalid-path` (exit `3`).

A directory named `build`, `dist`, `coverage` or `target` is read only when
`__init__.py`, or a TypeScript file that is not a declaration and has no
compiled JavaScript of the same name beside it, sits directly inside it, and
no pip `*.dist-info` directory does. In detail:

- `__init__.py` makes the directory a regular Python package, as InvenTree's
  manufacturing app `build` and Sentry's `sentry.build` are. A loose `.py`
  file is not enough: mypyc's `build/setup.py` and protoc's `*_pb2.py` are
  loose files in output.
- A `.ts`, `.tsx`, `.mts` or `.cts` file counts when it is not a declaration
  (`.d.ts`, `.d.mts`, `.d.cts`, `styles.d.css.ts`) and no compiled JavaScript
  of the same name (`.js`, `.mjs`, `.cjs` or `.jsx`) sits beside it: `tsc`
  writes JavaScript and declarations into `dist/`.
- A `*.dist-info` directory is the record `pip install -t` leaves beside each
  package it installs. A function staged for deployment, its package copied
  into `build/` with its `__init__.py` and its dependencies installed there
  with `pip install -t build/`, is output although it holds `__init__.py`.
  Read, it would duplicate every module and model and erase the edges into
  the real ones. A project's own package never holds a `.dist-info`. An
  `.egg-info` does not count: setuptools writes one beside a project's own
  `setup.py`.

Only the directory itself is examined. setuptools copies a package a level
down, into `build/lib/`, so `build/` itself holds no `__init__.py`. A
directory whose source sits only in subdirectories, such as a namespace
package, a Next.js `app/build/[id]/` route or a monorepo's
`packages/build/src/`, is skipped too. A name alone is not proof: InvenTree's
`build` app was dropped whole until this rule replaced the name check
(issue #123).

So every skipped directory is reported:

- on a `skipped` line in the summary;
- at the end of `trace` and `blast` text, and in their hint when a symbol is
  not found;
- in `repository.skipped_directories` in every `--json` document that
  describes a repository;
- in both trees' lists in `diff`;
- in the error when nothing was left to analyse.

Every build-named directory the rule read is named too, because what a
directory holds is not proof either: a copy of the project's source in
`build/` meets the rule (see the known limits below). Each is named:

- on a `read as source` line in the summary;
- in `repository.read_build_named_directories` in every `--json` document
  that describes a repository.

### Known limits

The rule reads what a directory holds, not how it was made, so it can be
wrong both ways.

Read although it is output:

- A plain copy of a package into `build/` (`cp -r`, no `pip install -t`) is
  read. Its duplicates can make the real routes and models ambiguous and
  erase correct edges. A stale copy does worse: its routes and models give
  confident edges into the copy, so a call to a route deleted from the source
  matches the copy's route instead of being reported as having no match. The
  summary's `read as source` line names every build-named directory read, so
  such a copy can be seen there and in the `--json` list.
- Output that holds `__init__.py`, or TypeScript with no JavaScript beside
  it, is read.
- One stray file is enough: a `.ts` file that is not TypeScript, such as an
  MPEG transport stream or a Qt translation, makes the whole build-named
  directory read.
- Ignore rules are not consulted. A gitignored `dist/` that meets the rule is
  read like any other directory.

Skipped although it is source:

- TypeScript compiled in place (`tsc` with no `outDir`, the layout `cdk init`
  creates) puts `index.js` beside `index.ts`. A build-named source directory
  compiled that way is skipped, and reported.
- A directory whose source sits only in subdirectories, as above.
- A build-named directory that cannot be listed is skipped and reported with
  the rule, although nothing in it was checked.

Not reported:

- A JSON error document carries no `repository` object, so it has neither
  list. The `symbol-not-found` and no-sources errors name the skipped
  directories in their hint; other errors do not.
- The text forms of `parse`, `normalize` and `match` do not name the
  skipped directories; their `--json` documents do. `normalize` with nothing
  left to read reports 0 files rather than an error.
- The directories read because they hold source are named only on the
  summary's `read as source` line and in the `--json` documents. The text of
  `trace`, `blast`, `parse`, `normalize` and `match`, and every form of
  `diff`, does not name them, and `diff` does not carry the before tree's
  list.
- The other clients name neither list: the MCP server's `map`, `trace`,
  `blast` and `diff` answers and its symbol-not-found errors, the terminal
  interface's trace, blast, gaps and map screens (its summary screen names the
  skipped directories, and its not-found message shows the CLI's hint), the
  desktop window and the browser explorer.

---

## Global flags

| Flag | Meaning |
|---|---|
| `--json` | Emit a JSON document instead of a human summary. Valid after the subcommand, or before the path when there is no subcommand: `cartograph --json .`, `cartograph trace --json <symbol>`. |
| `--strict` | Exit `7` when some files could not be parsed, a directory below the path could not be listed, or a source file or directory name is not valid UTF-8. Off by default. |
| `-v`, `-vv` | Increase log verbosity. Logs always go to stderr. |
| `-h`, `--help` | Usage. |
| `-V`, `--version` | Version string. |

`CARTOGRAPH_LOG` overrides `-v` when set. It is deliberately not `RUST_LOG`: a
developer analysing a Rust project should be able to set `RUST_LOG` for their
own program without Cartograph's logging changing underneath them.

---

## Exit codes

Scripts branch on these. They are a contract; changing one is a breaking change.

| Code | Name | Meaning |
|---:|---|---|
| `0` | success | The analysis completed. Diagnostics may still have been reported. |
| `2` | usage | Unknown flag, missing argument, bad value, an option before a subcommand. Also `cartograph` with no arguments. |
| `3` | input | The path given is missing, unreadable, or holds no supported source. A directory below it that cannot be listed is skipped with a warning instead. |
| `4` | analysis | The analyser failed. A defect or an environment problem, not user error. |
| `5` | not found | `trace` or `blast` was given a symbol the graph does not contain. |
| `6` | ambiguous | `trace` or `blast` was given a symbol matching more than one node. Nothing was chosen. |
| `7` | partial | Some files could not be parsed, a directory could not be listed, or a source name is not valid UTF-8, and `--strict` asked for that to be a failure. |

`1` is deliberately unused. It is what a panicking process produces, so an
unexpected `1` is always a bug report rather than an ambiguous signal.

A partial analysis is **not** an error by default. Real repositories contain
files no parser handles; the counts are reported in the summary and in
`summary.files_failed`, and the run still exits `0`.

### Audit fields and strict mode

In match JSON, client_test_path marks conventional test paths and
totals.test_path_http_edges counts the HTTP edges from them. Other paths
may also contain tests. The diagnostics array and totals.files_failed
show parse problems. confidence_calibrated is false. A candidate with
mount_prefix_unresolved cannot produce an edge, regardless of its score. One
whose prefix is a stated default is not one of those: it has prefix_defaults
instead.

The diff field http-contract signals that the canonical request or route
changed while the same two symbols remained connected. Source line moves
alone do not count.

Strict mode applies to summary, parse, normalize, match, trace, blast and
both diff inputs. An otherwise successful partial result is still emitted,
with a partial-analysis error and exit code 7. It composes with
`--exclude-tests`, which changes what is reported, never the exit code. Parse
failures are counted before the filter runs, so `--strict --exclude-tests`
still exits 7 when the file that could not be read is in a test path.

client_test_path and totals.test_path_http_edges come from an older audit
heuristic, not from `path-test/1`: it also matches `tests.py` and not
`e2e/` or `testing/`. With `--exclude-tests`, an edge from a path only the
heuristic names is kept and still counted in test_path_http_edges. Because
`tests.py` is not a test path under `path-test/1`, Django's `tests.py` files
stay in: on InvenTree `d96174c`, `blast` of `part/models.py:Part` falls from
323 dependents to 93 with the flag, and 62 of those 93 are in `tests.py`.
A broader rule would be a new rule, `path-test/2`, not a change to this one.

These figures re-derive from a clean checkout of InvenTree at `d96174c`. From
its root, run `cartograph blast part/models.py:Part --json`, with and without
`--exclude-tests`, and count the entries of `result.reached` and those whose
`node.file` ends in `tests.py`. The CHANGELOG's other InvenTree figures come
from the same root: `cartograph match . --json`, with and without
`--exclude-tests`, gives the HTTP and ORM edge counts as `totals.edges` and
`totals.orm_edges`, and
`cartograph trace src/frontend/src/pages/stock/StockDetail.tsx:StockDetail --json`
gives the most paths any symbol has (17), counted as the leaves of `steps`. A
change to what the analysis finds can move them; update them with it.

### What strict mode actually keys on

`--strict` fires on `files_failed` — files that could not be read or parsed
**at all**, such as one that is not valid UTF-8 — on any directory below
the path that could not be listed, whose files were never read, and on source
under a name that is not valid UTF-8, which was not read either. It does **not** fire on syntax
errors, because tree-sitter is error-tolerant: a file full of unbalanced braces
still yields symbols, imports and call sites, and those facts are real.

The practical consequence is worth stating plainly, because it surprises
people: a directory of four hundred syntactically broken TypeScript files
analyses successfully under `--strict` and reports four hundred diagnostics.
That is the intended distinction between a **recoverable diagnostic** and a
**fatal failure** — the first cost you some facts, the second cost you a whole
file. Both are reported; only the second changes the exit code.

---

## stdout and stderr

- **stdout** carries the command's result and nothing else.
- **stderr** carries diagnostics, progress and logs.

Under `--json`, stdout is a single JSON document — on success *and* on failure,
so a consumer never has to decide whether to parse. A failing `--json` run
emits `{"schema_version": …, "command": …, "errors": [...]}`.

**The one exception is a usage error.** A command line that cannot be parsed —
an unknown flag, a missing argument, `--json` placed before a subcommand — is
rejected by the argument parser before any output mode exists. It exits `2`,
reports on stderr, and writes nothing to stdout, `--json` or not. A subcommand
name after an option is this error even where a path could stand:
`cartograph --json version` does not analyse a directory called `version`
(#269). Write `./version`, or put `--` before it, to name the directory.

In text mode a failure writes nothing to stdout, so a pipe receives nothing.

**Errors** are reported as `error[<slug>]: <sentence>`, optionally followed by
candidates and a `hint:` line. The slug is stable and machine-greppable; the
sentence is for a person. Internal detail — a parser error string, an errno —
appears only under `-v`, never in the message.

**Progress** appears on stderr only when all three hold: the analysis is at
least 500 files, stderr is a terminal, and `--json` is off. It reports every
250 files — a fixed count rather than a time interval, so two runs over the
same repository produce the same stream.

**Colour is not used at all.** Plain text is what stays readable in a pipe, a
log file and a screen reader alike.

**A broken pipe is success.** `cartograph . | head -5` closes the pipe after
five lines; that is what `head` does by design, and it exits `0`.

---

## What is not here

There is no `watch`, `serve` or `ask` command. ASK — an AI explanation of
evidence Cartograph has already derived — exists only in the desktop
application, and only when enabled for a repository. The MCP server is its own
binary, `cartograph-mcp`, and MAP is the desktop application; neither is a
subcommand of `cartograph`. A command that exists but does not work is a
documentation defect, so nothing is present as a stub.
