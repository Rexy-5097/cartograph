# Local API contract — `cartograph-serve` (experimental)

- **Base:** `http://127.0.0.1:<port>`. By default the server takes a free port and prints it at start; `--port` sets it.
- **Format:** every response is JSON (`application/json; charset=utf-8`) except static files.
- **Field names:**
  - Totals, languages and diagnostics are the pipeline's own types, so they keep its snake_case names (`files_failed`, `http_call_edges`).
  - Every type added for the browser is camelCase.

## Session and headers

| Rule | Detail |
|---|---|
| Token | Printed once at start, as `http://127.0.0.1:PORT/#token=<64 hex>`. The page moves it from the fragment into `sessionStorage` and removes it from the address bar. |
| `X-Cartograph-Session: <token>` | Required on every `/api/*` request, or 401 `no-session`. |
| `Host` | Must be `127.0.0.1:PORT` or `localhost:PORT`, on every request (static files included), or 421 `wrong-host`. |
| `Origin` | If present on `/api/*`, it must be `http://127.0.0.1:PORT` or `http://localhost:PORT`, or 403 `cross-origin`. CORS preflight is never answered. |
| Response headers | `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cross-Origin-Resource-Policy: same-origin`, `X-Frame-Options: DENY`, and `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'` |

## Errors

```json
{ "kind": "staleSelection", "message": "That selection belongs to an earlier analysis.", "hint": "Select the relationship again on the current map." }
```

`kind` is either a `DesktopErrorKind` (the same names the Tauri shell uses) or a server kind.

| Status | Kinds |
|---|---|
| 400 | `bad-request` (a missing, malformed or, on the overview routes, unknown or repeated parameter; or a request head the reader refuses); `selection-too-long`; `cutTooLarge`, `cutTooDense`, `invalidCut`, `invalidMembersQuery` |
| 401 | `no-session` |
| 403 | `cross-origin` |
| 404 | `not-found` (endpoint, static file); `unknownEdge`, `unknownNode`, `unknownGroup`; `notFound` (source not cited, outside the root, or missing) |
| 405 | `method` |
| 409 | `staleSelection`, `noAnalysis`; `noOverview`, `repositoryTooWide`, `repositoryTooDense`, `overviewTooLarge` |
| 421 | `wrong-host` |
| 500 | `internal` (a server or desktop defect), `no-assets` (`dist-browser` not built) |
| 503 | `busy` (overview routes only), with `Retry-After: 1` |

- **R-6 change on every route.** A desktop `internal` error is now 500 on the existing routes too. It was 400, by the mapping's default arm. No existing route's status, body or headers change otherwise; the existing routes keep their lenient parser, where the last of a repeated parameter wins and unknown parameters are ignored.
- **`Retry-After`** is sent only with `503 busy`, after the security headers. Every other response's head is byte-identical to before R-6.
- **The overview kinds** (`noOverview` to `busy`) are described in [Architecture Overview: errors](#errors-1).

`DesktopError::is_user_correctable` is intentionally unchanged by R-6. It is true only for `notFound`, `notADirectory`, `permissionDenied` and `noSupportedSources`, and is never serialised. Whether an overview error can be recovered from is carried by its status and structured fields, described below.

## Endpoints

All ids are graph-local numbers, valid only with the `analysis` they came from.

### `GET /api/status`

```json
{ "repository": "flagsmith", "phase": "ready", "analysis": 2, "running": null, "error": null, "experimental": true }
```

- `phase` is one of `idle`, `running`, `ready` or `failed`.
- `analysis` is the newest *completed* analysis.
- `error` is a `DesktopError` for the latest failed run, e.g. `noSupportedSources` with `<absolute>` in place of the path.

### `POST /api/analyze`

Starts a reanalysis of the same repository. There is no body, and no path can be given. The response is `202 {"started": <id>}`; if a run is already in progress, it returns that run's id. Poll `/api/status` until `analysis == started`.

### `GET /api/analysis`

The existing desktop `AnalysisPayload`, unchanged:

- `analysis`, `repository`;
- `summary{files, failed, nodes, edges, clusters}`;
- `scene{nodes[{id,x,y,cluster,label,kind}], edges[{id,source,target,kind}], clusters[{id,label}]}`.

### `GET /api/report`

`AnalysisReport`, from `report::compose`:

```
{ analysis, elapsedMs,
  totals: { files, files_clean, files_with_diagnostics, files_failed, symbols, routes, routes_composed,
            http_observations, exact, strong, ambiguous, no_match, unsupported, dynamic_resolved,
            dynamic_partial, orm_models, orm_tables, orm_ambiguous, nodes, edges, http_call_edges,
            client_call_edges, orm_edges, cross_language_edges, diagnostics },
  languages: { typescript, tsx, python },
  decisions: [ { clientFile, clientLine, clientRoute, status: "exact"|"strong"|"ambiguous"|"no-match"|"unsupported"|"other",
                 unsupportedReason?, candidates: [ { route, file, line, handler?, confidence,
                 methodCompatibility, pathCompatibility, reasons[] } ] } ],
  ormAmbiguous: [ name ],
  diagnostics: [ { file, severity, kind, message, line? } ],
  nodes: [ { id, file?, line? } ] }
```

`status: "other"` covers a future `MatchStatus` variant, since the enum is non-exhaustive.

### `GET /api/evidence?analysis=A&edge=E`

The existing `EvidenceRecord`:

```
{ analysis, edge, kind,
  source{id,label,kind}, target{id,label,kind},
  confidence, calibrated: false, provenance, deterministic,
  evidence, location{file, line, column?} }
```

### `GET /api/node?analysis=A&node=N`

`NodeDetail`:

```
{ analysis, node, label, kind, file?, line?,
  outgoing: [ {edge, kind, node, label, nodeKind} ],
  incoming: [ … ] }
```

### `GET /api/trace?analysis=A&node=N`

`TracePayload`:

```
{ analysis, from, maxDepth, stop?,
  steps: [ { edge, to, stop?, next: [ … ] } ] }
```

`stop` is `chain-end`, `max-depth` or `cycle`. This is the core's `trace` unchanged, with the default depth of 10.

### `GET /api/blast?analysis=A&node=N`

The existing `BlastPayload`:

```
{ analysis, target,
  reached: [ {node, depth, confidence, via} ],
  calibrated: false, routes: "representative" }
```

### `GET /api/source?analysis=A&file=F[&line=L]`

`SourceExcerpt`:

```
{ analysis, file, firstLine, highlight?, lines[], totalLines }
```

- `F` is repository-relative and percent-encoded.
- It is served only if some node or edge of analysis `A` cites `F`.
- At most 61 lines, centred on `L`, from a file of at most 2 MB.

### Static

`GET /` serves `browser.html` (or `index.html`); `GET /assets/*` serves the built JS and CSS. These need the right `Host` but no token, because they contain no repository data.

## Architecture Overview (R-6, experimental)

> **Experimental.** These routes implement R-6 (`R-6-api-design.md` §12.6, decisions R6-D1 to R6-D16) over the R-4 desktop API. ADR-0024 and ADR-0025 remain **Proposed**. Nothing here is a stable interface.

Three routes, all `GET` and all subject to the session rules above:

| Route | Returns | Expensive work |
|---|---|---|
| `GET /api/overview` | `OverviewTree` (the group tree, node positions and initial cut) | layout, count and write of the tree |
| `GET /api/overview/cut` | `CutResult` (one cut, aggregated) | the aggregation |
| `GET /api/overview/members` | `MembersPage` (one page of one aggregate's relationships) | the scan and sort of the key's members |

Any other method on these paths is `405 method` ("That method is not allowed here."), with no `Allow` header, as on the existing routes; `HEAD` included. `/api/overview/<anything else>` is `404 not-found`.

### Order of checks

Each request stops at the first failure, in this order:

1. **Security:** `Host` (421), `Origin` (403), session token (401). These are the existing checks, unchanged.
2. **Method:** anything but `GET` is 405.
3. **Request target:** more than 12,288 bytes is `400 selection-too-long`, before any parameter is decoded. See [The request target](#the-request-target).
4. **Shape:** the strict parameter parser described below gives `400 bad-request`.
5. **An analysis exists:** `409 noAnalysis` if none has finished yet.
6. **Cheap checks:** run without admission, in R-4's order (see each route).
7. **Admission:** `503 busy` if no slot is free in time. See [Admission](#admission).
8. **Expensive work:** under the slot. Its refusals are typed, and there is never a partial response.

The response is serialised under the slot and written to the socket after the slot is released.

### Strict parameters

The overview routes, and only they, parse their query strictly:

- **Form:** every pair must be `name=value`. A bare `name` gives "Every parameter must be written as name=value."
- **Encoding:** each part must percent-decode as the existing decoder does, where `+` is a space. Otherwise: "A parameter is not correctly percent-encoded."
- **Names:** each name must be one the route accepts. Otherwise: "An unknown parameter was sent. This route accepts: …"
- **Repetition:** no name may appear twice. Otherwise: "The parameter X is repeated."
- **Whole numbers:** a whole number is ASCII digits only. No sign, space, decimal point or empty value.

All of these are `400 bad-request` with a `message`.

### `GET /api/overview?analysis=A[&budget=N][&childThreshold=K]`

| Parameter | Rule | Message when broken |
|---|---|---|
| `analysis` | required; whole number | "analysis is required." / "analysis must be a whole number." |
| `budget` | optional; a whole number from 1 to 2,000 (`maxCutElements`) | "budget must be a whole number from 1 to 2000." |
| `childThreshold` | optional; a whole number of at least 1 | "childThreshold must be a whole number of at least 1." |

**Defaults (provisional).** `budget` (N) defaults to **30** and `childThreshold` (K) to **12**: `PROVISIONAL_BUDGET` and `PROVISIONAL_CHILD_THRESHOLD`. Both are provisional, uncalibrated values and may change. Sending them explicitly gives the same tree, byte for byte.

**Checks, in order.** No admission is needed for these:
1. `staleSelection` (409) if `A` is not the current analysis.
2. `noOverview` (409).
3. `repositoryTooWide` (409) if the start set's floor (its top-level groups) exceeds 5,000.
4. `overviewTooLarge` (409) if an O(1) lower bound on the tree's size already exceeds 32 MiB.

**Under admission:** the layout, then a count of the serialised bytes that stops at 32 MiB, then one exact write. A tree over the limit is `overviewTooLarge` with `bytesAtLeast = 33,554,433`; no buffer over the limit is ever allocated. A layout that disagrees with the tree is `internal` (500).

**Caching.** For the default N and K of the current analysis, the result is built once and kept for that analysis: the tree, or a refusal (`noOverview`, `repositoryTooWide`, `overviewTooLarge`). It is then served without admission, as the same bytes. A request that waited re-checks the cache inside its slot, so a cold default tree is built once. A tree with any other N or K is built per request, under admission, and is never cached. `busy` and `internal` are never cached.

**`OverviewTree`** (`schema: "cartograph.overview/1"`):

```
{ schema, analysis,
  rules: { boundary: "manifest-path/1", tests: "path-test/1" },
  calibrated: false,
  coverage: { filesRead, filesFailed, filesWithParts, filesWithDiagnostics },   // each SplitCounts
  repositoryOnly: { ormAmbiguous },
  groups: [ { id, index, parent: <group id> | null, depth,
              kind: "repository"|"project"|"folder"|"file"|"unlocated",
              path, label, basis?: { rule, files, nested }, structural?, rootManifests?, test?,
              region: { x, y, r },
              counts: { parts, coverage{…}, residual: { filesRead }, languages: { ts, py, other },
                        requests: { exact, strong, ambiguous, no-match, unsupported, other? },
                        diagnostics, childGroups, revealed } } ],
  nodes: [ { id, group: <group id>, test: "test"|"non-test"|"unknown", x, y } ],
  fileGroup: [ [ path, <group id> ] ],
  initialCut: { expanded: [ index ], budget, childThreshold, floor, overBudget, elements,
                step: "full"|"over-budget"|"structural"|"fallback" },
  limits: { maxCutElements: 2000, startSetCeiling: 5000, maxMembersPage: 500,
            maxCutRelationships: 10000, maxRequestTarget: 12288, maxTreeBytes: 33554432 },
  extent }
```

- **`SplitCounts`** is `{ total, test, nonTest, unknown }`.
- **Groups** are listed so that `groups[i].index == i`, and `groups[0]` is the repository.
- **`limits`** holds the six values this server enforces. A client reads them from here rather than hard-coding them.
- **`initialCut.expanded`** is a cut the server will serve. Send it as `expanded` to the cut route.

### `GET /api/overview/cut?analysis=A&(expanded=LIST|expandAll=true)&tests=T`

| Parameter | Rule | Message when broken |
|---|---|---|
| `analysis` | required; whole number | as above |
| `expanded` | exactly one of `expanded` and `expandAll`. A comma-separated list of group indices, each a whole number; empty means the start set | "Send exactly one of expanded and expandAll." / "… not both." / "expanded must list group indices as whole numbers, separated by commas." |
| `expandAll` | only the value `true` | "expandAll accepts only the value true." |
| `tests` | required; `include` or `exclude` | "tests is required." / "tests must be include or exclude." |

**Start-set canonicalisation (HTTP only).**
- `expanded=`, `expanded=0` and `expanded=0,0` (any list made only of `0`, the repository, which is implicit) all name the start set. The route sends each to the session as `[]`, so all of them get byte-identical responses, with `"expanded": []`.
- Nothing else is rewritten. A list containing any other index keeps its order and any repeats, and is passed as sent. A malformed list is refused, and `expandAll` is passed as is.
- **The desktop API is unchanged.** `AnalysisSession::overview_cut` still echoes the list it was given, as in R-4; only this HTTP boundary normalises.

**Checks, in order.** No admission is needed for these:
1. `staleSelection` (409).
2. `noOverview` (409).
3. The cut itself, as R-4 checks it:
   - `unknownGroup` (404), e.g. "Group 999 is not part of this analysis.";
   - `invalidCut` (400), e.g. "Group 2 is expanded, but the group containing it is not.", with hint "Expand a group only after expanding every group above it.".
4. **For the start set** (the cut equal to the one with nothing expanded, however it was written):
   - `repositoryTooWide` (409) if its floor exceeds 5,000 (`startSetCeiling`). The start set is exempt from the 2,000-element cap up to that ceiling.
   - Then `repositoryTooDense` (409) if this analysis has already recorded the start set as over the relationship guard.
5. **For any other cut, `expandAll` included:** `cutTooLarge` (400) if it would display more than 2,000 elements (`maxCutElements`). For example: "This view would show 3,075 elements. The most one view can show is 2,000."

**Under admission:**
- The aggregation runs with a guard of **10,000 relationship entries**, counted as `aggregates + hiddenRelationships + internal` whatever the filter. The guard applies to **every** cut, the start set included.
- The aggregation stops at the first entry past the limit. That proves the cut is over, so the refusal claims `relationshipsAtLeast = 10,001`, never a total.
  - The start set is then `repositoryTooDense` (409). The decision is recorded for the analysis, so a dense start set is aggregated at most once. A start-set request that waited re-checks the record inside its slot.
  - Any other cut is `cutTooDense` (400).
- A defect in the graph is `internal` (500), even when the guard was passed first.

**`CutResult`.** Byte-for-byte what R-4's `overview_cut` returns for the same cut: the same schema, the same order, and no truncation or substitution. A cut over a limit is refused, never trimmed.

```
{ analysis, expanded: [ index ], expandAll, tests,
  elements: [ { type: "group", id } | { type: "symbol", id } ],
  contexts: [ { group, filesRead, filesFailed, filesWithParts, filesWithDiagnostics, languages, requests, diagnostics } ],
  aggregates: [ { id: "<kind>|<from>|<to>", kind, from, to, count, hidden, testInvolved,
                  classes: { "test>test", …9 keys }, hiddenClasses,
                  distinctSources, distinctTargets, distinctPairs,
                  confidence: [ { provenance, value, deterministic, count } ], direct } ],
  hiddenRelationships: [ { id, kind, from, to, hidden, hiddenClasses, reason: "test-filter" } ],
  summary: { perKind: [ { kind, total, testInvolved, excluded, aggregated, internal } ],
             internal: [ { element, kind, count, hidden, testInvolved, classes, hiddenClasses } ] } }
```

- **Endpoints:** `from`, `to` and `element` are `{ type: "group", id }` or `{ type: "symbol", id }`.
- **Conservation, per kind:** `total = excluded + aggregated + internal`. The `perKind` totals add up to the analysis's edges.

### `GET /api/overview/members?analysis=A&kind=K&from=F&to=T&tests=X&offset=O&limit=L`

| Parameter | Rule | Message when broken |
|---|---|---|
| `analysis` | required; whole number | as above |
| `kind` | required; a relationship kind in kebab case: `import`, `call`, `inherits`, `implements`, `references`, `http-call`, `orm-access`, `queries` | "kind must be a relationship kind, such as http-call." |
| `from`, `to` | required; `g<group index>` (an index into `groups`) or `n<node id>` | "from must be g<group index> or n<node id>." |
| `tests` | required; `include` or `exclude` | as above |
| `offset` | required; whole number | "offset must be a whole number." |
| `limit` | required; whole number | "limit must be a whole number." |

`g<i>` is resolved to `groups[i].id` of the current tree, and `n<id>` to that node. All R-4 checks then run, in R-4's order, so a request with two faults gets the same error as R-4 gives.

**Without admission:**
1. `staleSelection` (409).
2. `noOverview` (409).
3. `unknownGroup` or `unknownNode` (404), checked for `from` and then for `to`. A `g` index beyond the tree is `unknownGroup`.

**Under admission (R6-D16):** a one-row page costs as much as a full one, because the key's members are scanned and sorted first. Then, all as `invalidMembersQuery` (400):
1. **Overlapping ends:** "A relationship's two ends must be separate: neither may contain the other."
2. **`limit` outside 1–500:** "A page holds between 1 and 500 rows; 0 were asked for."
3. **`offset` beyond the members:** `offset > total` is refused ("The page starts at 99, beyond the 1 matching relationships."). `offset == total` is an empty last page.

**`MembersPage`:** R-4's, unchanged.

```
{ analysis, key: { kind, from, to }, tests, total, offset, limit,
  rows: [ { analysis, edge, kind, source{id,label,kind}, target{id,label,kind},
            confidence, calibrated, provenance, deterministic, evidence,
            location{file, line, column?}, sourceTest, targetTest } ] }
```

Pages of `limit` from `offset = 0` tile `total` exactly once, in a stable order. `total` counts the key's members under `tests`. With `include`, it is the aggregate's `count + hidden`.

### Errors

Every overview error is a JSON body with `kind` and `message`, and usually a `hint`. Some also carry one structured field. No error ever comes with partial data.

| Kind | Status | Route(s) | Structured field | Recovery |
|---|---:|---|---|---|
| `repositoryTooWide` | 409 | tree, cut (start set) | `cutLimit` (`form: "startSet"`) | Final for this analysis: analyse a sub-folder. |
| `repositoryTooDense` | 409 | cut (start set) | `relationshipLimit` (`form: "startSet"`) | Final for this analysis: analyse a sub-folder. The tree is still served. |
| `noOverview` | 409 | all three | none | Final: analyse again with the overview enabled. |
| `overviewTooLarge` | 409 | tree | `treeLimit` | Final for this analysis: analyse a sub-folder. |
| `staleSelection` | 409 | all three | none | Reopen the overview for the current analysis. |
| `noAnalysis` | 409 | all three | none | Wait for the first analysis to finish. |
| `cutTooLarge` | 400 | cut | `cutLimit` (`form: "expanded"` or `"expandAll"`) | Change the request: expand less, or collapse. |
| `cutTooDense` | 400 | cut | `relationshipLimit` (`form: "expanded"` or `"expandAll"`) | Change the request: expand less, or collapse. |
| `invalidCut` | 400 | cut | none | Expand every ancestor of an expanded group. |
| `invalidMembersQuery` | 400 | members | none | Fix the page or the ends. |
| `unknownGroup` | 404 | cut, members | none | Reopen the overview; the index is not in this tree. |
| `unknownNode` | 404 | members | none | Reopen the overview. |
| `selection-too-long` | 400 | all three | `targetLimit` | Collapse some groups. The client keeps its last valid view. |
| `bad-request` | 400 | all three | none | Fix the parameters. |
| `busy` | 503 | all three | `reason` | Temporary: retry after `Retry-After: 1` second. |
| `internal` | 500 | all routes | none | A defect: report it. |

The structured fields are:

```
cutLimit:          { requestedElements, maxElements, form: "startSet"|"expanded"|"expandAll" }
relationshipLimit: { relationshipsAtLeast, maxRelationships, form }   // relationshipsAtLeast = maxRelationships + 1
treeLimit:         { bytesAtLeast, maxBytes, groups, nodes }          // a lower bound, never a total
targetLimit:       { targetBytes, maxTargetBytes, expandedGroups? }
busy:              { kind: "busy", message, reason: "queue-full"|"wait-expired" }
```

Examples, as served:

```json
{"kind":"repositoryTooWide","message":"This repository has 5,001 top-level groups. The overview can show at most 5,000 at once.","hint":"Analyse one of its folders instead.","cutLimit":{"requestedElements":5001,"maxElements":5000,"form":"startSet"}}
{"kind":"repositoryTooDense","message":"The top level of this repository has more than 10,000 relationships. The overview can carry at most 10,000 in one view.","hint":"Analyse one of its folders instead.","relationshipLimit":{"relationshipsAtLeast":10001,"maxRelationships":10000,"form":"startSet"}}
{"kind":"cutTooDense","message":"This view would carry more than 10,000 relationships, the most one view can carry.","hint":"Expand a smaller group, or collapse one first.","relationshipLimit":{"relationshipsAtLeast":10001,"maxRelationships":10000,"form":"expanded"}}
{"kind":"cutTooLarge","message":"This view would show 3,075 elements. The most one view can show is 2,000.","hint":"Expand a smaller group, or collapse one first.","cutLimit":{"requestedElements":3075,"maxElements":2000,"form":"expandAll"}}
{"kind":"busy","message":"Cartograph is busy with other overview requests. Try again in a moment.","reason":"queue-full"}
```

The categories are:
- **Final for the analysis** (409): `repositoryTooWide`, `repositoryTooDense`, `overviewTooLarge`, `noOverview`. Retrying the same analysis cannot succeed.
- **Fixable by changing the request:** 400 and 404.
- **Temporary:** `busy` (503).

### Limits

| Limit | Value | Applies to | Refusal |
|---|---:|---|---|
| Cut elements, C (`maxCutElements`) | 2,000 | every cut except the start set; also the upper bound of `budget` | `cutTooLarge` 400 |
| Start-set ceiling, H (`startSetCeiling`) | 5,000 | the start set's floor; the tree | `repositoryTooWide` 409 |
| Relationship entries (`maxCutRelationships`) | 10,000 | every cut, the start set included | `repositoryTooDense` 409 / `cutTooDense` 400 |
| Tree bytes (`maxTreeBytes`) | 32 MiB (33,554,432) | the tree | `overviewTooLarge` 409 |
| Request target (`maxRequestTarget`) | 12,288 B | the three overview routes only | `selection-too-long` 400 |
| Members page (`maxMembersPage`) | 500 rows | members | `invalidMembersQuery` 400 |
| Request head (`MAX_HEAD`) | 16 KiB, unchanged | every request | `bad-request` 400, "request head too large" |
| Request body (`MAX_BODY`) | 1 KiB, unchanged | every request | `bad-request` 400 |
| Admission | 2 active, 8 queued, 2 s wait | expensive overview work | `busy` 503 |

### The request target

- **What is measured.** The target is the raw request target (path and query) as sent, in bytes, before any decoding. A target of exactly 12,288 bytes is parsed; 12,289 is refused.
- **Where it applies.** Only the three overview routes check it, before the query is parsed. An existing route with a longer target is unaffected, up to the 16 KiB head limit.
- **The cut route's count.** It also reports `expandedGroups`, but only when it can read that safely without decoding: the raw `expanded` value appears once, holds only digits and commas, and has no empty token. Then the message says about how many groups of that size fit, and the hint is "Collapse some groups and try again.". The other routes, and an unreadable `expanded`, give `targetLimit` without `expandedGroups` and with no hint.
- **The selection is never trimmed or substituted.** The server refuses; it does not serve part of the list.
- **The head backstop.** A head (request line and headers) over 16,384 bytes is refused by the reader before routing, as before, with `400 {"kind":"bad-request","message":"request head too large"}`.
  - That leaves 16,384 − 12,288 − 15 (`GET `, ` HTTP/1.1`, CRLF) = 4,081 bytes for headers.
  - Cookies use most of that headroom: a browser `fetch` with them was measured at 3,629 bytes of headers, against 588 without.

**Client rules** (R-6 §7.4 and §7.5):
1. **Send `credentials: "omit"`** on every API `fetch`. The session travels in `X-Cartograph-Session`, never in a cookie.
2. **Pre-check the target.** Before sending a cut, encode the full target exactly as it will be sent and compare its byte length with `limits.maxRequestTarget`. If it is over, send nothing.
3. **Never trim the selection.** Keep the last valid view, say how many groups fit, and offer to collapse:
   - `floor((maxRequestTarget − fixed + 1) / (digits + 1))` groups of `digits` digits fit;
   - `fixed` is the length of the target without the list.
4. **Treat both refusals alike.** A `selection-too-long` or a head `400 request head too large` reply is handled the same way: keep the last valid view.
5. **Use `expandAll=true` only for the expand-all cut.** Send it in place of a list only when the selection is exactly that cut, every group expanded. Never send it as a shorter spelling of a different selection.

### Admission

There is one process-wide controller for the expensive overview work:
- **Bounds:** at most **2** run at once (`MAX_ACTIVE_HEAVY`), and at most **8** wait (`MAX_QUEUED_HEAVY`).
- **Order:** first in, first out.
- **Wait:** a waiting request gives up after **2 s** (`MAX_HEAVY_WAIT`), measured on a monotonic clock from entering the queue.

**What it covers.** One controller is shared by:
- tree builds (non-default N and K, and the first default build);
- every cut aggregation;
- every members scan.

Cuts, trees and members pages wait in the same first-in, first-out line.

**Refusals.** A request that cannot be admitted gets `503 busy` with `Retry-After: 1`, and is not retried by the server. The reason is one of:
- `queue-full`, at once, when 2 run and 8 wait;
- `wait-expired`, when 2 s passed in the queue.

`busy` is never cached.

**What bypasses it:**
- every refusal from the cheap checks (target, shape, stale, no overview, unknown group or node, invalid cut, the element limits, a recorded dense start set);
- a cached default tree or tree refusal;
- every existing route, `/api/status` included.

**Releasing the slot.** The slot is released by an RAII permit on every path (success, error, panic), before the socket write.

**Threads.** The controller runs synchronously on the connection's own thread. It creates no thread, worker or channel, and holds its lock only to update counters, never while work runs.

**Out of scope: no connection cap.** There is still one thread per accepted connection, as in M18. A burst of connections creates that many short-lived threads, most of which are refused at once with `queue-full`. A process-wide connection cap is out of scope for R-6, as ADR-0024 records.

### Verification

`experiment/browser-explorer/verify/verify_api.py` covers:
- **Section 8:** the overview routes.
- **`--load`** (meant for Airflow): test 50, 3 clients × 40 cuts, and test 60's first half, 3 clients paging every start-set key. No 503 may occur.
- **`--burst`:** test 60's second half, 32 members requests on a key of 100,000 members, with the server's operating-system thread count sampled.
- **`synth`:** writes the deterministic repositories `members`, `wide` and `dense` that `--burst` and the refusal checks use.

The server's in-process tests cover the remaining tests. They read the controller's own active and queued counts.

## Not in the API

These are deliberate omissions:
- choosing a repository or path;
- uploading anything;
- ASK and AI;
- writing settings;
- directory listing;
- reading an arbitrary file;
- diff.
