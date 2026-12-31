# State — Cartograph

> Layer: project · **Update at the end of every session** · Machine-readable
> twin: [../artifacts/project-state.yaml](../artifacts/project-state.yaml)

## Current position

| Field | Value |
|---|---|
| Last accepted milestone | **M16 — ASK** (accepted 2026-09-22) |
| Status | M00–M16 **ACCEPTED**; M17 **in progress, not accepted** |
| Branch | `main` |
| Next permitted milestone | M17 — **unlocked**; it is the final milestone |
| Last accepted checkpoint | `cartograph-m16` (immutable, commit `c9cde1b`) |
| Spec | Frozen V3, August 2026 |
| Version | 0.1.0 — the move to 1.0.0 is M17's release step and has not happened |

> `current_milestone` in the ledger reads **M17**, with `status: IN_PROGRESS`.
> `cartograph_cli::version::MILESTONE` is asserted equal to it by a unit test,
> so the two must move together — in a pull request, because the constant is
> product code and a bookkeeping commit may not touch it. The ledger said the
> pair advances in the first M17 pull request; it did not move in #69–#72 and
> advances in PR #73. Unlike M11–M16, it moves while the milestone is still
> being built, so `cartograph version` reports M17 before all of M17 exists.
> The milestone identifier is not the semantic version: that stays 0.1.0
> until the v1.0 release step.

## M17 — in progress

Scope, from [M17-public-launch.md](../milestones/M17-public-launch.md): v1.0
stable, the technical writeup, and a VitePress documentation site.

- **Technical writeup** — merged in #70, after the traceability remediation in
  #69 that traced every figure it uses to a committed artifact.
- **Documentation site** — merged in #73, built from `docs/` and link-checked
  on every pull request. It is
  [published to GitHub Pages](https://rexy-5097.github.io/cartograph/) from
  `main`. #82 gave it a home page and a theme of its own.
- **v1.0 stable** — not begun. The workspace version is 0.1.0 and no `v1.0.0`
  or `cartograph-m17` tag exists.
- #71 and #72 corrected stale resolver documentation.

## What exists

- **M16: ACCEPTED** — ASK, delivered as twenty-two reviewed pull requests
  through the fork, #46 through #67 — implementation slices interleaved with
  the ADR decisions each one needed first. Scope recorded in
  [ADR-0021](../../docs/adr/ADR-0021-ask-boundary-and-citation-contract.md).

  **The one condition no offline test can prove has now been observed once.**
  A developer ran the `#[ignore]`d harness at
  `crates/cartograph-desktop/tests/live_groq.rs` on their own machine, against
  a real key held in the Windows Credential Manager, through the production
  path and nothing else: `GrantedRepository::establish`, `KeychainStore`,
  `ask::explain_with_os_keychain`, `GroqProvider` over `UreqTransport`. What
  the run printed, verbatim:

  | | |
  |---|---|
  | credential supplied | yes |
  | repository grant established | yes |
  | ASK opt-in enabled | yes |
  | credential available | yes |
  | model | `openai/gpt-oss-120b` |
  | HTTP + parse + validate | yes |
  | elapsed | 1.977211s |
  | explanation items | 2 |
  | every item cited | yes |
  | citations verbatim in the bundle | yes |
  | frontend payload safe | yes |
  | credential deleted afterward | yes |
  | ASK opt-in restored to off | yes |
  | test result | ok — 1 passed, 0 failed |

  **What that establishes.** A real provider answered through the shipped
  assembly, and both halves of the citation contract held against a live
  answer rather than a fixture: every item carried a citation, and every
  citation was re-checked byte for byte against the evidence bundle that was
  actually sent. The serialised payload did not contain the repository
  identity. The `Drop` guard removed the credential and switched ASK back off,
  and the harness re-read both to confirm it.

  **What it does not establish, and is not claimed.** One request, one
  machine, one model, one subject tree — the parser fixtures, chosen because
  they are small and public. It is not a measurement of answer quality, not a
  claim about any other repository, and not evidence about latency: 1.977211s
  is a single sample. The harness is developer-only and `#[ignore]`d, so CI
  never runs it and no automated check depends on it.

  **No production credential surface was introduced, deliberately.** Nothing
  the product ships can put a key into the keychain: no settings panel, no
  key field, no environment-variable path, no CLI path, no configuration
  entry. That gap is the frozen v1 scope, and the provisioning step therefore
  lives in the ignored test rather than in the product. RULE 013 holds on
  every path — with no key and no network the feature still returns the
  derived evidence.

  **Two earlier attempts failed in the developer's shell, not in the
  product.** The first delivered a credential carrying NUL bytes, because
  Windows PowerShell does not connect two native commands with an operating
  system pipe: it decodes the child's stdout and re-encodes it, adding a UTF-8
  BOM and a line ending. UTF-16LE-encoded ASCII is valid UTF-8, so nothing
  downstream objected until `http` refused a control character in a header
  value. The second delivered six bytes beginning with `ESC`, a terminal's
  bracketed-paste marker. Both were located with a synthetic sentinel and no
  credential, and both were fixed by changing shells rather than code — the
  successful run used interactive Git Bash, whose pipe is byte-transparent.
  No production code was changed in response to either, and the harness still
  refuses malformed input rather than repairing it.

  **Accepted on its stated criterion** on 2026-09-22, checkpointed as
  `cartograph-m16` on merge commit `c9cde1b`. The pair advanced in PR #67 and
  the tag followed it, so `cartograph version` reports M16 at the tagged
  commit.

  **Not delivered:** no way for an ordinary user to install a key. A settings
  panel is a frozen v1 non-goal and an environment-variable path is forbidden,
  so `CredentialStore::set` has no production caller and the only provisioning
  route is the ignored test. Anyone without one gets the degraded path, which
  is the path RULE 013 requires to be fully useful. Also outstanding: on
  Windows a DNS failure is reported as an unreadable reply rather than an
  unreachable host, found during this milestone's diagnosis and left as a
  follow-up.

- **M15: ACCEPTED** — the MCP server, delivered as three reviewed slices through
  the fork (PRs #38, #41, #43), a test-isolation fix (#44) and #45 for the
  version prerequisite. Scope recorded in
  [ADR-0020](../../docs/adr/ADR-0020-mcp-boundary-and-authorization.md).

  The milestone puts the graph where an agent already is. `cartograph-mcp`
  speaks MCP over stdio and exposes exactly four tools — `map`, `trace`,
  `blast`, `diff` — over **one** repository identity, granted in argv when the
  server is launched.

  **Accepted on its stated criterion**, and the client was a real Claude Code
  session rather than a hand-written harness. `map` returned the A4 view
  byte-identically across runs; `trace` walked TypeScript → Python over an
  http-call at confidence 0.784, then `orm-access` to `Order` and `queries` to
  the table `orders`, reaching a table in three hops with evidence and
  provenance on every step; `blast` returned three dependents at depths 1–3
  carrying weakest-link confidence; `diff` over the two granted trees returned
  *added 3, removed 0, changed 0, unchanged 8*.

  **"And nothing else" was tested, not assumed.** Four distinct ungranted trees
  were refused across `map`, `trace` and `diff`, and **both** cross-repository
  `diff` directions were refused. `trace` against an ungranted tree refused on
  authorization rather than reporting an unknown symbol — so authorization
  precedes analysis at the client boundary too.

  **Privacy held.** No response carried an absolute path, a parent path, the
  opaque identity or a token, and the refusal echoes none of its input. An
  ungranted tree that *exists* and an ungranted path that does *not* produced
  byte-identical refusals, so existence is not disclosed either.

  **Not delivered:** no Rust grammar — the workspace compiles only the
  TypeScript and Python tree-sitter grammars, so a Rust repository maps empty
  and no Rust symbol can be traced; no desktop consumer of MCP; no reusable
  packaging for a third party; and analysis latency on a large repository
  remains a follow-up concern rather than a solved one.

- **M14: ACCEPTED** — GitHub PR integration, delivered as two reviewed slices
  through the fork (PRs #33, #34), a correction the first live run forced (#36),
  and #37 for the version prerequisite.

  The milestone puts the review where the decision is made. `cartograph diff
  --markdown` renders it; a workflow obtains two trees, runs the binary and
  posts what it returns. **No service, no backend, no analysis logic in YAML** —
  the business-model line, *"runs the binary in the user's own CI — no server,
  no hosting cost"*, is intact.

  **Accepted on its stated criterion**: the Action runs on Cartograph's own PRs.
  On [#35](https://github.com/Rexy-5097/cartograph/pull/35), two
  `pull_request_target` runs went green through all ten steps — the first logged
  `created comment 5522919367`, the second `updated comment 5522919367`. The
  comment was **created 08:32:23Z and updated 08:35:41Z**, and the count of
  comments carrying the marker stayed at **exactly 1**. A third dispatch on #37
  behaved identically.

  **The workflow came from `main`, provably.** Head `81c0285` carries its own
  copy whose step 8 reads *"Check out the head tree"*; `main` reads *"Fetch the
  head tree"*; the run executed **Fetch**. A fork cannot alter the workflow that
  reviews it.

  **`pull_request_target` is required, not convenient.** On `pull_request` a
  fork's token is read-only, so `pull-requests: write` cannot be granted and the
  comment 403s — the criterion would be unreachable for a fork contribution.
  Safety comes from never executing pull-request code: the binary is built from
  the base commit at step 5, the head arrives at step 7, and `build.rs` exists
  only in `cartograph-cli`, so the head is not on disk when the only build
  script runs. The analyser reads files and never executes them.

  **The first live run failed, and the failure improved the design.**
  `actions/checkout` now refuses a fork's head under `pull_request_target`
  without `allow-unsafe-pr-checkout: true`. The opt-in was not taken; #36
  fetches the head as a tarball, which unpacks with **no `.git`, no remote and
  no stored credential**. "The head is data" became a property of the
  filesystem rather than of intent, and the guardrail stays armed for whoever
  edits the file next.

  **Scopes are `contents: read` and `pull-requests: write`**, reported by the
  runner itself on both runs. No token and no runner-local absolute path
  reached a comment or a log. GitHub's 65,536-character limit is handled by
  dropping whole lines and saying so — established on a 2 MB synthetic review,
  not on a live pull request.

  **Not delivered:** no reusable `action.yml` for third parties; no desktop
  integration; and **a populated relationship table has never been observed
  live**, because every dogfood pull request changed only Markdown or Rust, so
  each review correctly read *"No architectural change."* A workflow also
  cannot validate a change to itself — the trigger reads from the base branch,
  so #34 and #36 were each reviewed by the version they replaced. HARD GATE 4
  is a product-usage clock and is the owner's to start; its 30-day period began
  with M13's acceptance and has not elapsed.

- **M13: ACCEPTED** — structural diff, delivered as three reviewed slices
  through the fork (PRs #30, #29, #31, plus #32 for the version prerequisite).

  The milestone answers "what changed architecturally between two branches?",
  and it could not begin until a prerequisite ADR-0014 had deferred twice was
  met: **stable cross-run identity**. Two branches are two independent
  analyses, so nothing about a handle survives between them — `NodeId` restarts
  at zero in each graph. Identity is `(kind, name, file)`, with the line
  deliberately excluded so an edit above an artefact does not rename it. Two
  independent analyses of Airflow `9b43d6abc0fc` assigned identical identities
  to all **3,104** nodes, and Zulip `0ce8f6278cde` to all **1,308**.

  **Accepted on its stated criterion**: a diff of two real branches listing
  added, removed and changed edges with evidence. Airflow `ed68491d8b` to
  `9b43d6abc0` gives **20 added, 5 removed, 3,304 unchanged**, and the result
  is legible as a real refactor — `DagsFilters` stopped calling two hooks
  directly and those calls appear in new components. Every reported edge
  carries kind, provenance, confidence, location and its observation.

  **The changed case needed real source to exercise.** The upstream revision
  pair produced none, so one declared HTTP method was removed from a client
  call: the same artefact still requests the same endpoint, and the evidence
  *about the method* weakens. Same source identity, same target identity, same
  kind; confidence **0.98 → 0.784**, which is exactly the undeclared-method
  factor. 0 added, 0 removed, 1 changed, 3,323 unchanged.

  **A rename is remove-plus-add, by policy**, because matching renames means
  guessing from similarity and a wrong guess claims one artefact became
  another. A move within a file is matched.

  **The scope line's second half is delivered as an API, not as a view.**
  `layout(prev_graph, new_graph, prev_positions)` holds artefacts where the
  reader last saw them: across the same Airflow pair, **all 3,071 survivors
  kept their positions while a plain layout would have moved every one**, and
  2,257 of those artefacts had been renumbered between the analyses. No desktop
  client consumes it yet, so the benefit is not visible in MAP.

  **Inherited, not fixed:** `node_for` merges artefacts sharing
  `(kind, name, file)`, so two same-named methods in one file were already a
  single node before identity existed. The diff cannot distinguish what graph
  construction never distinguished. `provenance` and `file` changes remain
  unit-tested rather than observed on a real corpus. HARD GATE 4 is a
  product-usage clock and is the owner's to start.

- **M12: ACCEPTED** — blast radius, delivered as three reviewed slices
  through the fork (PRs #24, #25, #26, plus #28 for the version prerequisite).

  The milestone answers "what breaks if I change this?" by **reverse
  reachability over one graph**, and the decision it turned on is arithmetic:
  path confidence is the **weakest step, not the product**
  ([ADR-0018](../../docs/adr/ADR-0018-blast-radius-confidence.md)). Multiplying
  would score a five-hop chain of 0.98 edges at 0.90 and one of 0.80 edges at
  0.33 — ranking a long certain chain below a short doubtful one, and measuring
  depth rather than evidence. A node is scored by its best-supported route.

  **Accepted on its stated criterion**: cross-stack impact sets with evidence.
  On Airflow (`9b43d6abc0fc`), the Python class `Connection` reaches **767
  artefacts at depth 5, nine of them TypeScript** — React components, the
  generated client, the query hooks — through the HTTP boundary. All 767 `via`
  ids resolve to edges carrying kind, provenance, confidence and location.
  Zulip (`0ce8f6278cde`) gives 113 at depth 1 for `Stream`. Core, CLI and
  desktop agree entry for entry.

  **The clients decide nothing** (RULE 002): each calls `blast_radius` once.
  No cross-run identity was introduced — reverse reachability runs over one
  graph, and `id.rs` is untouched, so ADR-0014's gate still stands for M13.
  A selection held across a re-analysis is refused as `StaleSelection` rather
  than answered, because `NodeId` restarts at zero and would otherwise name a
  real but different artefact.

  **Confidence is still an uncalibrated prior** — `calibrated: false` travels
  with every payload, and M08's ECE of 0.18 is unchanged. One representative
  route is reported per artefact, not all of them. Where many edges converge,
  a particular route edge can be hard to click, and a node can be geometrically
  unclickable — which is why Slice 3 added find-by-name.

- **M11: ACCEPTED** — MAP, the desktop application, delivered as four reviewed
  slices through an open-source fork (PRs #18, #19, #21, #22, plus #23 for the
  version prerequisite).

  M11 added a **second client, not a second implementation**. ADR-0001 claimed
  the CLI, desktop and MCP server are peers of one core; that was not quite
  true, because the sequence turning a directory into a graph lived inside the
  CLI *binary*, which nothing can depend on. It now lives in
  `cartograph-pipeline`, so the claim is true rather than aspirational.

  Layout is computed in Rust and **copied to the renderer without arithmetic** —
  asserted with bit equality on both sides, because a tolerance would pass a
  frontend transform. Sigma draws and computes nothing. The evidence record is
  a **lookup** rather than part of the render payload, so ten thousand nodes do
  not carry data nothing draws. A selection cannot outlive its graph: `EdgeId`
  restarts at zero per analysis, so a stale id would otherwise resolve to a
  *different* relationship, and the Rust side refuses it by generation token.

  **Accepted on two criteria.** MAP answers "what is this system?" — judged
  PASS by the project owner on Apache Airflow (`9b43d6abc0fc`): 3,104 nodes,
  3,350 edges, 313 clusters, with 175 HttpCall edges from TypeScript into
  FastAPI handlers and 60 tables. And 10,000 nodes at 60 FPS — six foregrounded
  runs, median 6.70–10.00 ms and p95 11.10–14.30 ms, both inside the 16.67 ms
  budget every time.

  **Not every corpus produces a map that rich.** Zulip gives 1,308 nodes but
  **zero routes** and one table, because it registers URLs through
  `rest_path(...)`, which the resolver does not recognise; full-stack-fastapi
  gives 2 nodes. Both are inherited M07/M08 resolver coverage, not rendering —
  the same desktop draws all three faithfully. Worst frames of 31–47 ms are
  real, occasional stutter. The Windows MSI bundle cannot be produced because
  `tauri.conf.json` declares only a `.png` icon.

- **M10: ACCEPTED** — incremental analysis, delivered as correctness first.
  A parse fact cache keyed by content hash, recorded semantic read-dependency
  tracking through the resolver, a per-file Stage C ORM access cache with
  dependency-aware reuse, and failure-safe publication. The invariant is
  `incremental_result == clean_rebuild_result`, checked by canonical semantic
  graph equality with the clean rebuild **retained as oracle**.

  Measurement chose the target: Stage C was 894.8 ms of a 950.9 ms cold resolve
  on zulip (94.1%), and is now 4.34 ms warm. The other derived structures were
  measured and deliberately not cached — ExportedConstants 1.8 ms, ModuleIndex
  0.29 ms, RouteIndex 0.032 ms, RouterIndex 0.005 ms. The claim is **work
  avoided** (1,067 hits / 0 misses on an unchanged tree), not milliseconds;
  `<250 ms` was never adopted as a criterion and is not claimed as met.

  **Its scope line is wider than what shipped.**
  [ADR-0014](../../docs/adr/ADR-0014-m10-scope-reconciliation.md) (Accepted)
  records that content-hash node identity, notify file watching and the local
  graph database are **deferred, not delivered**. Stable cross-run identity
  carries a forward obligation: **M13 requires it unconditionally**; M12 does
  not, by its stated acceptance. ADR-0014 states the gate that work must pass.

  622 tests, 9/9 gates and 98/100 on Windows. Both caches are process-local, so
  the CLI cannot yet benefit across invocations. The zulip and airflow mutation
  evidence is **recorded, not re-run at acceptance** — the pinned mirrors live
  outside the repository and were unavailable on the acceptance machine, so all
  ten opt-in harnesses were skipped.

- **M09: ACCEPTED** — the first developer-facing release. Six commands over
  one shared pipeline, a versioned `--json` document (`schema_version` 1.0)
  with a conformance suite, documented and tested exit codes, and an npm
  launcher that reimplements nothing.

  The accepted state is PR #15 **plus** PR #16. Moving development to Windows
  found a privacy defect: redaction was gated on `Path::is_absolute()`, which
  on Windows requires a drive or UNC prefix, so a path rooted on the current
  drive (`\rooted\secret`) was reproduced in full — in the serialised
  `repository.requested` field and in the human-readable error. On Unix the
  two predicates are equivalent, so CI never saw it. `discovery::is_rooted`
  (`is_absolute() || has_root()`) now owns the question at both call sites.
  `c578b42` was **not** tagged: its gates fail on Windows.

  **The analyser is byte-identical to `cartograph-m08`**, so M09 inherits
  M08's accuracy limits rather than improving on them. 497 tests, 9/9 gates
  and the full CLI surface pass on `x86_64-pc-windows-msvc`; zulip
  (`0ce8f627`, 1,539 files) and full-stack-fastapi (`162344da`, 156 files)
  both analyse clean with no path leakage. Windows is now validated for
  **development**, not for release artifacts — only the Linux and
  Apple-Silicon binaries are built and smoke-tested by CI.

- **M08: ACCEPTED** — a measurement baseline, not completed calibration
  science. Confidence is an uncalibrated prior selected by evidence class,
  not a probability. ECE 0.1819/0.1825, MCE 0.35, all under-confidence;
  overconfidence is unmeasurable because the low bands have no verified
  observations. Recall measured where M07 left it open: HttpCall 117/129,
  OrmAccess 1401/1883, chains 3 of 5. **24.9% of edges are unverifiable and
  every figure is an upper bound.** No production threshold changed.

- **M07: ACCEPTED** — the acceptance criterion is met four times over. Four
  complete chains run from hand-written React components in Airflow's UI,
  through generated clients, to database tables, traversing shared graph
  nodes with confidence, provenance, evidence and a location on every edge.
  M07 began as a negative finding and that record stands unaltered; what
  followed was remediation, not revision. **Recall for HttpCall, OrmAccess
  and chains remains UNMEASURED**, and only Airflow yields frontend chains —
  both open limitations, recorded rather than hidden.
- **M07 remediation** — import resolution, configuration-object requests,
  router prefix composition and client-wrapper call edges. Three complete
  chains now run from a hand-written React component to a database table on
  Airflow. 379 false ORM accesses removed, including five of M07's six
  reported chains. Route and Queries metrics unchanged at 1.000.
- **M07: real-repository validation** — a pinned seven-repository corpus,
  scope declared before measuring, ground truth authored by an instrument that
  never sees analyser output, two full passes, and eleven attacks on the
  benchmark's own machinery. Route extraction and model-to-table resolution
  both reach precision 1.000 and recall 1.000 on their in-scope ground truth.
  **Six fully verified chains across seven repositories, none beginning at a
  frontend file** — real frontends call through generated client wrappers, so
  no URL appears at the call site. Five engine defects found by reading output;
  ten future-work items recorded and none built.
- Rust workspace, six crates. Domain model (evidence/provenance/confidence
  enforced by construction), architecture graph over petgraph, testkit with
  the spec's worked cross-stack chain as fixtures.
- **M06: ORM and database resolution** — SQLAlchemy and Django models to
  tables, handler-to-model access, and the complete cross-stack chain walkable
  end to end. Two defects found by output inspection: a Django `Meta` name
  collision, and a graph identity split (ADR-0011).
- **M05: dynamic URL resolution** — symbolic value model, restricted expression
  evaluation, cross-file constants, partial reconstruction into the unchanged
  M04 matcher. Real repositories: zero additional matches, zero regressions;
  those corpora use runtime-configured SDK clients M05 correctly refuses.
- **M04: cross-language route matching** — the first semantic join and the
  first `HttpCall` edges, with candidate indexing, deterministic compatibility
  rules, a discriminating-evidence requirement, and ambiguity that produces no
  edge. Validated on FastAPI/Flask/DRF; the discriminating rule removed 138
  false edges found in Flask's own repository.
- **M03: canonical route normalisation** — one observation in, one canonical
  form out. Five parameter dialects, URL decomposition, template structure,
  explicit refusal of regexes and dynamic paths. No matching: a `CanonicalRoute`
  cannot reference another observation.
- **M02: Python extractor** (peer of the TypeScript one behind one dispatch):
  imports, symbols with `__all__` handling, decorators, calls, f-strings,
  HTTP observations, and shared `RouteObservation` for verb/route decorators
  and URL-conf entries. Smoke-tested on FastAPI/Flask/DRF (384 files, 0 failed).
- **M01: TypeScript/TSX extractor** (tree-sitter, contained behind a
  language-neutral fact model): imports, symbols (+enclosing/+export), call
  sites, string/template/concatenation structure, HTTP observations,
  error-tolerant diagnostics. CLI `parse` command. Smoke-tested on zustand
  (35 files) and swr (194 files).
- 335 tests passing; fmt/clippy(-D warnings)/check clean; ts_extraction
  criterion group (numbers internal).
- AgentOS v1.0.0 vendored under `agentos/`, validator PASS 99/100.
- Governance: PROJECT_RULES (25 rules), ARCHITECTURE, ROADMAP, CHECKPOINTS,
  SECURITY, CONTRIBUTING, AGENTS, AGENTOS docs; CI; PR/issue templates;
  CODEOWNERS; quality gates QG-001…009; milestone definitions M00…M17;
  9 Cartograph ADRs.

## What does NOT exist (deliberately)

No template evaluation (M05), no ORM (M06), no LSP, no template *evaluation* (M05 — structure is preserved, not
evaluated), no ORM (M06), no storage, no incremental engine, no desktop, no
MCP, no AI. `cartograph-resolver` remains a doc-only crate.

## Open risks

- exFAT working volume: no hard links (cargo falls back to copying), AppleDouble
  `._*` sidecar files; mitigated via .gitignore + `make clean-sidecars`; see
  docs/development/external-storage.md.
- Confidence priors are uncalibrated until M08.
- Node identity is graph-local until M10.

## Session log

| Date | Session outcome |
|---|---|
| 2026-12-31 | The three FastAPI enhancements built in three PRs from Basant-creator, each merged on green CI with `main` equal to the tested tree: #359 (#321, SQLModel classes are models), #360 (#318, an endpoint is linked to its `Depends(...)`) and #361 (#328, router prefixes from constants and settings), the last as `6ee1a7b`. Owner's decision on #328, in ADR-0026 (Proposed): a prefix that is a setting's default stated in code is linked at half confidence and marked in every output; the environment is never read. JSON schema 1.8 for documents that carry the mark. A hand-written project in the shape of the FastAPI full-stack template went from 2 of 12 requests right to 12 of 12, with 18 of 18 table links and no false one; no real FastAPI repository was run, and FastAPI, SQLModel and pydantic-settings were not installed. 2,798 Rust and 221 desktop tests pass; 434 trees and InvenTree compared with `main`: no link lost, 8 new. One independent review each (Sonnet, serious findings verified on Opus); the corrections had no second one. Found and not fixed: `session.delete(item)` in Python is counted as a request (no false link). |
| 2026-12-31 | Every open issue labelled bug fixed in nine PRs from Basant-creator, #349 to #357, each merged on green CI with `main` equal to the tested tree; the last is `b37c81e`. Closed: #258, #275, #301, #323, #324, #325, #326, #327 and #343 (checklist of 17: 16 fixed; the owner decided that `/users/${id}` beside `/users/me` stays ambiguous). #301 follows ADR-0025 (Proposed): a declaration is named by what contains it, `AuditRepo.create`, so names of methods change once in the output. A request to a method the view does not serve has no match (Flask, Django, Django REST Framework; the tables of the latter two are from knowledge, not checked against an installed copy). MCP tools refuse unknown arguments. Each group had one independent review (Sonnet, serious findings verified on Opus); the corrections had no second one. 2,730 Rust and 212 desktop tests pass; 434 trees and InvenTree compared with `main` before each merge. The outside PRs #277, #289 and #290 were closed at the owner's word and their fixes written anew. Open for the owner: SECURITY.md support policy; `docs/releases/README.md` says no release exists. |
| 2026-12-30 | #329, #333, #334 and #335 fixed in one PR from Basant-creator, #345 (`783cbe0`), merged on green CI as `de5160f` (17 checks; `main` is the tested tree). A Flask-SQLAlchemy model without `__tablename__` has the library's default table when `db` is traced to `SQLAlchemy(...)`, and `trace` says why where the table is not known; a Django generic view is linked to its `model`; the project's own manager methods and `create_user` are accesses; names passed on by a star import are followed for views and `models.Order`. One independent review (four Sonnet, two Opus verifiers) found views linked to a `model` that their `get_queryset` does not show, and four smaller cases: fixed, with tests (2,589 pass); the fixes themselves have had no second independent review. About 350 projects compared with `main`: only additions; InvenTree 3,875 accesses to 3,879, none lost. Known limits: only `db.Model` is found as a base, not `database.Model`; a model that inherits from one with a table stays without one. |
| 2026-12-29 | #316, #317, #322 and the first step of #320 fixed in one PR from Basant-creator, #344 (`0fd32af`), merged on green CI as `e2c4033` (17 checks; `main` is the tested tree). #320 stays open for the routes themselves. A request through the project's own client is followed to what its functions do with the path, and refused when something is put before it; `blast` and the MCP server list refused requests that may reach the target; every answer names view sets on a Django REST Framework router; `diff` sets apart what the later code may still have. JSON schema 1.7. Two independent reviews of the first version found true links it refused and removals it excused: fixed, with their cases as tests (2,581 pass). About 360 projects compared with `main`: only wrapped requests changed, none of them a true link. A wrapper that adds only a host is refused now, as an axios instance is (#310 has the question). |
| 2026-12-29 | #308 and #309 fixed, and two parts of #310, in one PR from Basant-creator, #315, merged on green CI as `ac17e29`; `main` equals the tested tree. Everyday Django and SQLAlchemy queries give an access when the call is the ORM's and the object a session by what the code says of it, or by name where it says nothing (InvenTree: 3,180 accesses to 3,875, none lost). An axios interceptor that leaves the address alone keeps the base, and what a test does to an instance counts only in tests. One independent review of each half found 14 problems: 12 fixed and tested, two narrowed (names that look like a session, speed with very many named handlers). A bug hunt of the final `main` (six finders, two verifiers) confirmed 60 raw findings, none new from this change: 0 wrong links in four written projects, but 30 of 56 requests and 17 of 62 table links found. Open: #258 and #275 (outside PRs), #301 and the rest of #310 (owner's design decisions). The findings are filed as #316-#343, the minor ones together in #343, each reproduced on `ac17e29`. |
| 2026-12-28 | #300 and #307 fixed in one PR from Basant-creator, #314, merged on green CI as `f526e2e`; `main` equals the tested tree. An awaited request with type arguments is read like any other; an object with a `url` is a request only when the function given it is shown to send one, else it is refused as `SenderUnknown`, and what a mock library is told is not observed. One independent Sonnet review found the first version refusing many true wrappers, linking axios loggers, dropping two kinds of request silently and quadratic on large files; all reproduced and fixed by looking the function up by name, and the rewrite has had no second independent review. 126 small projects are now a permanent test. Of 187 test projects 19 differ from `main`, all intended; InvenTree is unchanged. 2,561 tests pass. Known costs: a method that shares its name with the only sender in the project may still be linked; a file with 5,000 imports takes about 1.8 times as long. Still open of the ranked list: #301, #308, #309, #310. |
| 2026-12-27 | README rewritten with the logo and pictures from the website, #311, merged (`main` `f82b4ad`, its own CI passed). Six small issues fixed in two PRs from Basant-creator, merged on green CI: #312 (#299, #302, #303, #304, #305) and #313 (#306). An empty `blast` or `trace` is no longer given as a finding; the summary counts refused model names and files in an unread language, and says when no backend route was found; `cartograph symbols` lists the names the queries accept; schema `1.6` carries the new counts, `match --json` is unchanged. An MCP client may leave `tree` out when one tree was granted. Review found `app.js` beside `app.py` uncounted, and a relative granted path in an MCP error; both fixed before the PRs. InvenTree and 170 small projects give the same relationships as `main`. `main` `90ccbcb` equals the tested tree (2,541 tests), and its own CI passed. Still open from the 2026-12-25 bug hunt: #300, #301, #307, #308, #309, #310; from before it: #258, #275. Owner to decide: whether MCP may show folder names when several trees are granted (ADR-0020). Lesson: two worktrees sharing one Cargo target reuse each other's crates unless the sources are touched on a switch. |
| 2026-12-25 | Twelve open issues fixed in four PRs from Basant-creator, merged on green CI: #294 (#259, #260, #273, #274), #295 (#257, #268), #296 (#256, #269, #270, #271) and #297 (#261, #263); `main` `39f54ff` equals the tested tree. The gates follow the active milestone and see machine paths they missed; the MCP server and the CLI say when part of the tree was not read; a table option is read only from one plain assignment; columns count characters. CI on #294 also found that `run_benchmark.py` failed with its output on another drive, fixed there. InvenTree `match` is unchanged, and so are 239 small audit projects. Known costs: `trace` and `blast` JSON over a tree with something unread declares schema 1.5; columns in `parse --json` change on lines with non-ASCII text; a few contrived table-option forms that `main` read correctly are refused. One independent Sonnet review for each PR: minor findings only on #294 and #295, none on #296 and #297. Gates: 2,495 workspace tests on the combined tree, fmt, clippy, docs build and links; QG-005 to QG-009 on the tree with #294, #295 and #296; the full gates on `main` by CI. Open issues: 2, #258 and #275, each with an outside contributor's PR (#277, #289 with its follow-up #290), not merged: they wait for the owner, and #277 still aborts on two forms. An audit of the result found 78 overlapping gaps, none from this round; the 12 to fix before first users were filed on 2026-12-27 as #299 to #310; on InvenTree 0 of about 102 checked links were wrong, and 22 of 98 true HTTP links and 230 of 375 ORM accesses were found. `crates/cartograph-cli/tests/incomplete_analysis_cli.rs` is to be registered in QG-009 before M17 is accepted. M17 is unchanged: in progress, not accepted. |
| 2026-12-24 | Five audit findings fixed in two PRs from Basant-creator, merged on green CI: #292 (#262, #286) and #293 (#264, #265, #266); `main` `97bfc1d` equals the tested tree, and its own CI passed. django-ninja mounts are composed into the routes; what a package's `__init__.py` binds a name to comes before the submodule of that name; `fetch('orders')` is refused as page-relative; `fetch` with `method: 'patch'` has an unknown method; a builtin's name is not a model access unless the model is imported. None of the five reproductions reproduces. InvenTree `match` is unchanged (331 decisions). Known costs: a `'patch'` call still gets a strong edge to the `PATCH` route, as #264 expects; some django-ninja mounts that are not read (through a variable, built by a function) are now refused, including a few that `main` had right at an empty prefix; `<base href>` is not read. django-ninja was not installed, so its rules come from its documented behaviour. One independent Sonnet review for each PR: 1 major (an `except ImportError: users = None` fallback lost a correct link), 9 minor; the major and 7 minor fixed with tests, 2 documented; the fixes had no second review. Gates: 2,449 workspace tests on the combined tree, fmt, clippy, validator 98/100 (baseline warnings), gates 9/9 on each branch, docs build and links. Open issues: 14. On the owner's instruction, PRs and commits now come from Basant-creator only. M17 is unchanged: in progress, not accepted. |
| 2026-12-23 | #285 fixed by #287 (Rexy-5097), merged on green CI as `9595a9e` with `main` equal to the tested tree. A Flask blueprint's `url_prefix`, on `Blueprint(...)` and on `register_blueprint`, is composed by Flask's rules across modules, factories and nesting; a prefix or a parent that is not proved refuses the route. Compared with what Flask 3.0.3 serves for 139 small, deliberately awkward applications: 8 have a wrong link (132 before), 52 only miss links (3 before), and no correct link `main` found is lost; not tried on a real Flask project. The 8, wrong before too: `/auth` against `/auth/` (3), and prefixes set in ways that are not read (5: `bp.url_prefix` assigned later, registration through a value, a parent passed through a loop). InvenTree `match` is unchanged. One independent Sonnet review: 4 major, 2 minor, all fixed with tests and re-run on the reviewer's cases; the fixes had no second review. Gates: 2,428 workspace tests, fmt, clippy, validator 98/100 (baseline warnings), gates 9/9, docs build and links. Issues: the two older bugs in the 2026-12-22 row are now filed as #285 and #286, and #267 is closed as no longer reproducing, on the owner's instruction. #286 (a FastAPI submodule shadowed by its package's `__init__.py`, minor) is open, among 20. Repository setting changed on the owner's instruction: `main` requires 16 status checks (every `ci.yml` job and `build · check links`), administrators included, so renaming a CI job blocks merges until the rule is updated. M17 is unchanged: in progress, not accepted. |
| 2026-12-22 | Ten audit findings fixed in six stacked PRs, split evenly: Rexy-5097 #278 (#250, #251), #279 (#253, #254), #280 (#255); Basant-creator #281 (#252), #282 (#246, #249), #283 (#247, #248). Each fix had one independent review, a re-test of the issue's reproduction before merging, and the combined builds a black-box comparison with `main` on realistic projects. That comparison found true edges the unit tests had missed being lost, and they were restored before merging, except one test-folder import case that #279 brought to `main` and #281 fixed. Every PR merged on green CI with `main` equal to the tested tree; final `main` `a95ae9a` rebuilt and all ten reproductions re-run and fixed. InvenTree `match` differs from the earlier `main` only in 18 Playwright calls, now refused; it runs about 14% faster. Deliberate refusals: run-time bases for every client (in-process test clients and hey-api axios SDKs included), and axios call-form requests on an instance with an interceptor, as `.get` already was. #267 (Tortoise, Odoo) no longer reproduces; left open for the owner. Reproduced, pre-existing and not filed: Flask `register_blueprint(url_prefix=...)` is ignored; `include_router(users.router)` reaches `users.py` when the package's `__init__.py` binds `users` to another module. |
| 2026-12-15 | All 41 open issues (#172–#177, #179, #189–#222) fixed in 22 PRs, #224–#245, split evenly: 11 opened and merged by Basant-creator (20 issues), 11 by Rexy-5097 (21 issues). Each fix had one independent review, and majors were re-verified on a fresh build. The PRs landed in three stacked batches, so each PR's CI ran on the tree `main` would have; the final batch passed 2,163 tests and 9/9 gates. Owner decisions: runtime-set axios bases are refused (InvenTree strong edges 75→42); `version --json` is documented as the one exception; trace paths are capped by `--max-paths` (default 1000); an unlistable directory is skipped with a warning. Final audit of `main` `395847a`: all 41 reproductions re-run and fixed, none regressed. A fresh hunt (six finders, three adversarial verifiers) confirmed 30 new findings: 0 critical, 2 severe, 13 major, 15 minor. The two severe: an axios instance called as `request({url})` ignores its baseURL, and Python httpx/aiohttp `base_url` clients are matched at the bare path. Most findings predate the round; six are gaps left by its PRs (#225, #229, #230, #238, #240), none of them a regression. All 30 filed as #246–#275 (Rexy-5097), most severe first, each re-reproduced on `395847a` from a minimal fixture before filing. M17 is unchanged: in progress, not accepted. |
| 2026-12-15 | Issue fixes merged as Rexy-5097, one Sonnet review each (no critical/major; minors applied): #171 (#169), #180 (#166), #181 (#161), #182 (#167, #178), #183 (#165), #184 (#164, opt-in schema 1.4), #185 (#168), #186 (#162), #187 (#163). Fork PR #139 (site search discovery) completed and merged as Basant-creator. Post-merge audit of `main` `f7bc3fe` (six finders, three adversarial verifiers, every finding reproduced): 39 confirmed, 35 after duplicates; 0 critical, 3 severe, 14 major, 18 minor. Severe: `architecture-review.yml` repeated `persist-credentials` (from #160's fix), so GitHub rejected the file and the review had not run since; fixed by #188 (merged, one Sonnet review). The other 34 filed as #189–#222 (Rexy-5097), each with a self-contained reproduction re-run from the issue text. Remaining severe: an unresolved `include_router` (app factory, `fastapi.FastAPI()`, module alias) leaves the child router at its unprefixed path; a star re-export in `models/__init__.py` loses every access, subclass and Call edge.  M17 is unchanged: in progress, not accepted. |
| 2026-12-15 | Ten open findings re-checked on `main` and filed as #160–#169 (Rexy-5097); three not filed (two documented behaviour, one not checkable cheaply). #160 fixed on `fix/m17-review-workflow-run`: GitHub now blocks `pull_request_target` on public repositories, so the review moved to `workflow_run` after a permissionless `architecture review request` workflow; the pull request is looked up by head and accepted only on an exact single match. Lookup tested against fork PR #139 (found; wrong and malformed SHAs refused). Takes effect once on `main`. |
| 2026-12-14 | #125 completed on `fix/m17-url-helper-detail` from `upstream/main`, on the owner's decision to resolve a URL helper's supplied second argument as the detail URL: the parser recognises the exact detail branch (`PrefixIfRelative::detail`) and the call's second argument (`EnumArgument::second`, false literals counted as absent); the resolver builds the detail path with the key as an unknown position, so a match is strong at most. Refused: no detail branch, no trailing slash, other placeholders, a third argument, a spread. InvenTree `d96174c`: 21 refused frontend calls resolve (6 strong, all correct; 9 ambiguous; 6 no-match), 0 existing matches changed. One Sonnet review (no critical/major; its falsy-literal and test-gap points applied). |
| 2026-12-14 | Open-issue triage and merges. Rexy-5097 PRs #146–#156 merged in order after a tested local rehearsal of all eleven (fmt, clippy, 1,526 tests, validator 98/100, gates 9/9; `main` matched the rehearsal after each merge). #138 re-raised as #157 (Basant-creator) on the new `main`. Issues #124, #140, #141, #142, #143 verified fixed on `main` by each issue's own reproduction and closed. #120 fixed on `fix/m17-review-comment-owner`: the review workflow adopts only a marker comment written by its own account (`REVIEW_AUTHOR`); four regression tests, one Sonnet review (no critical/major). #125 partly fixed by #144: `apiUrl(enum)` resolves; `apiUrl(enum, pk)` (24 InvenTree calls) awaits an owner decision on the truthy-argument assumption. |
| 2026-12-14 | Issue #126 fixed on `feature/m17-drf-queryset` from `upstream/main` `8d0e126`: a class-based view's `queryset`, its own or inherited in C3 order, is an ORM access by the view class, the node `View.as_view()` resolves to (ART-BUG-0012). InvenTree +232 class edges, 31 of 69 HTTP edges now reach a model; ground-truth sample 25 of 38 links found (was 0), none wrong; Label Studio +64, Paperless-ngx +18, Plane, Redash and Sentry unchanged; no existing edge changed. One independent Sonnet review (RULE 024): four wrong-result cases and an exponential C3 case confirmed and fixed. A Sentry slowdown (1.8x) found while measuring was fixed by a suffix index in `ModuleIndex`; Sentry now 26-44 s against `main`'s 222 s. Gates: fmt, clippy, 1,493 workspace tests, validator 98/100 (baseline warnings), gates 9/9, docs build and links. Also seen: #144 merged the #136 and #137 fixes into `main`, so those two PRs may be redundant. Open: 4 major and 6 minor evaluation findings unfiled; #120 unworked. M17 is unchanged: in progress, not accepted. |
| 2026-12-11 | Open-PR review and merge dry run. All 14 open PRs reviewed (one Sonnet reviewer each, Opus verification for critical/major; none found): review comments posted on #130, #131, #135 and #138. Our fixes, not pushed: #137 shows control characters in Markdown paths as control pictures (`7fb997b`) and names its `code()` test module apart from #118's (`ed39966`, else the two would not compile together); #136 documents two more minor known limits (`0559757`). Local dry run `integration/dry-run` (not pushed): 13 PRs merged on `upstream/main` `cf354d5` in order 117, 127, 128, 129, 134, 135, 119, 132, 133, 118, 137, 130, 131, 136; conflicts were the CHANGELOG (every pair) and appended tests (#130×#131, #136×#131, #136×#137), each resolved by keeping both sides. Combined gates: fmt, clippy, 1,491 workspace tests, desktop 203, TUI 46+8, validator 98/100, gates 9/9, gate and calibration tests, docs build and links clean. #138 (do-not-merge until ADR-0024/0025) conflicts with #137 by design: both add `Analysis.files` with different types and restructure `discover`; left for its author's rebase. New bugs from an external audit not yet filed: axios `baseURL` ignored, a method-less `fetch` matched to POST, `diff` missing a two-sided route rename, stale `cartograph version`. M17 is unchanged: in progress, not accepted. |
| 2026-12-10 | Critical fixes from the InvenTree evaluation, two branches from `upstream/main` `cf354d5`, not pushed. #122 (`feature/m17-unmounted-urlconf-not-root`, `e9d51a2`): an unmounted Django URL conf is no longer joined at the root; unknown mount prefixes are marked and refused; include names read through every binding; splices are mounts; test modules never place production code; the int rule never promotes a rival (ART-BUG-0010). InvenTree 14 -> 20 HTTP edges; five other repositories unchanged. #123 (`feature/m17-discovery-skip-dirs`, `e270ed1`): source in `build`/`dist`/`coverage`/`target` directories is read when `__init__.py` or untwinned TypeScript sits in it; skipped and read build-named directories are reported (schema 1.3) (ART-BUG-0011). InvenTree +304 graph edges, none lost. Independent reviews (RULE 024): #122 four rounds, #123 three; the last #122 round's criticals and majors are fixed (v5), its minors left as follow-ups; #123 round-4 fixes were not re-reviewed. New owner rule: one review per fix, reviewers on Sonnet. Gates on each branch: fmt, clippy, workspace tests (1,422 / 1,412), validator 98/100 (baseline warnings), gates 9/9. Open: push and PRs need owner approval; the two branches conflict in CHANGELOG, cli.rs, pipeline.rs, incremental.rs, summary_cmd.rs, render.js and the summary golden; 4 major and 6 minor evaluation findings not filed; `feature/tui-npm` (`b584e89`) unpushed. M17 is unchanged: in progress, not accepted. |
| 2026-12-08 | Layered 3D map and home-page product section on `feature/map-3d` (from `upstream/main` `5ebdc00`, after PR #115 merged); not pushed. One shared module, `docs/.vitepress/theme/map3d/map3d.js` (three.js 0.170.0, pinned in `docs` and `experiment/tui`), draws the real-project map in floors (screens, API, server code, tables) with a Flat view, search, a folder explorer, Uses / Used by with Back, and a pause control; the visualizer's last step (`Map3D.vue`, replacing `MapCanvas.vue`) and cartograph-tui's browser map both use it, the TUI serving it and three.js on exact 127.0.0.1 routes (foreign Host refused, 421). Positions stay the Rust layout's, fitted as before; dots that would overlap are nudged at most 4 units (ADR-0015). Home page: GitHub and Get started in the header, and a "See it on a real project" section with the live map and Flagsmith's figures (test share stated). Independent ui-reviewer pass (RULE 024): CONDITIONAL_PASS, its should-fix items fixed and checked in the browser (keyboard scope, focus, contrast, GPU buffers, WebGL release, claims). Open: no script records how `flagsmith-map.json` was produced (only commit 899aa38); the search list is not a full ARIA combobox; three.js adds a 527 kB chunk loaded on demand. Gates: fmt, clippy, 1,379 workspace tests, validator 98/100 (baseline warnings), gates 9/9, docs build and check-links clean. M17 is unchanged: in progress, not accepted. |
| 2026-12-03 | Terminal-interface demo `cartograph-tui` on `experiment/tui-demo` (from `upstream/main` `d745914`, after PR #113 merged), for owner feedback before anything goes into the npm package; nothing published. `experiment/tui/`: an Ink full-screen interface (folder browser, prompt, coloured output) where every result is the native engine's `--json` via the npm launcher's resolver; nothing analysed in JavaScript. Trace drawn as an animated box diagram; `m` serves the website's real-project map for the current folder on 127.0.0.1 only (page and `/map.json`, nothing loaded from the internet), `tmap` draws it in the terminal. Positions come from a small excluded helper `experiment/tui/scene` (`cartograph-scene`) over `cartograph-desktop`'s `analyze_report_as`; no engine or CLI change. Fixed on the way: Ink's full redraw blinking (line-diff screen writer), and an apparently empty map on Cartograph's own repository (its code is Rust, so 13 of 14 mapped parts are test fixtures; tests now shown when hiding them leaves nothing). Open for the owner: ship inside the launcher or as its own package, how prebuilt engines reach users, and a `cartograph map --json` command instead of the helper. Gates: fmt, clippy (helper), 1,379 workspace tests, validator 98/100 (baseline warnings), gates 9/9. Self-reviewed only: needs independent review (RULE 024). M17 is unchanged: in progress, not accepted. |
| 2026-12-01 | Site facelift on `lab/site-visualizer` (from `upstream/main` `a5a621a`, after PR #112 merged): plan in `experiment/site-facelift-plan.md`. Built in a lab (`/lab/`, noindex), reviewed by the owner, then promoted at the owner's request: the home page (`Landing.vue`) now speaks plainly ("Map your codebase. Prove every link."), benchmark figures, the Airflow terminal and the corpus marquee moved off it (they stay in Benchmarks), and a button in the middle of the globe opens a visualizer (`/visualizer`): a five-step walkthrough on the CLI's real `blast` fixture output, ending on Cartograph's real, animated, zoomable map of Flagsmith (899aa38, exported from the browser explorer). Orbit labels fold into dots behind the globe; dead styles removed; the visualizer and map load on demand. Docs build (57 pages) and check-links clean; checked in the browser at desktop and phone width. M17 is unchanged: in progress, not accepted. |
| 2026-11-25 | M18 browser-explorer experiment on `experiment/m18-browser-explorer` (from `upstream/main` `9ee0dea`; commits `fc491cc`..`eaec597`; not pushed, no PR). Randomly drew Flagsmith (seeded from `9ee0dea`, procedure fixed before the draw; pinned `899aa38`) and served Cartograph's real analysis (1,004 nodes, 1,092 edges, 0 cross-language) to a browser via `cartograph-serve`, an excluded std-only loopback server over additive read-only `cartograph-desktop` functions (report, trace, inspect, source), reusing GraphView/EvidencePanel/scene/blast/search. `verify_api.py`: all 21 counts, every node and edge, 61 evidence records equal `cartograph --json` (42 PASS). TRACE and BLAST match the CLI. Independent review: no critical finding, 1 important (blast colours) and 16 others fixed, 2 recorded as limits; a second independent check found 5 fixes incomplete, finished and re-tested (third round not re-reviewed). Main finding: Flagsmith's RTK Query frontend is invisible to the engine (no frontend-to-backend edge); 384 no-match from DRF routers; 74% of nodes are tests. Proposed ADR-0024 (not accepted; `ARCHITECTURE.md` unchanged). Reported, not fixed: 4 pre-existing Tauri-shell issues (AnalysisId race, grant ordering, `openapi-spec` slug, absolute path in JS state). Gates: fmt, clippy, 1,379 workspace tests, 112 desktop tests, validator 98/100, gates 9/9, docs build and links. Evidence in `cartograph-reviews/2026-11-25-m18-browser-explorer/`. M17 is unchanged: in progress, not accepted. |
| 2026-11-20 | Defect remediation programme on `fix/m17-defect-remediation` (29 commits on `b51eb3c`; last code commit `50cdc2a`; pushed to the fork and opened as PR #111 against `upstream/main` on 2026-11-25, not merged). Fixed T-001 (trace HTTP sentence), T-002 (Django view node via new `HandlerIndex`), T-003, T-004, T-006, T-007 (table recall 134→358 of 367 concrete models, 0 wrong), T-008 (MCP `SessionCache`), and T-009/T-010/AA-01 found on the way; T-005 (DRF routers) left for an owner scope decision as new capability. Twelve independent review rounds, each by a separate agent on adversarial fixtures run on three builds (later rounds executed fixtures for ground truth); every finding fixed with a test or documented as a limit in CHANGELOG and `docs/resolver/`; round 11 found no needless refusal, round 12 verified the last change leaves output unchanged. Six repositories (CVAT, Plane, Label Studio, Paperless-ngx, and unfamiliar NetBox and doccano with truth frozen before the first run): 0 wrong of 358 tables, 8,099/8,099 checkable ORM edges and 657/657 HTTP edges re-derived correct, 0 false trace claims, MCP staleness 15/15. Gates: 1,374 tests pass (147 new; each round's tests fail on its parent commit except named controls), clippy, fmt, validator 98/100, gates 9/9, docs build; ignored suite 26/28 with the 2 baseline alias failures. Licence, ADR-0023 and ownership records untouched; protected archives and frozen truth unchanged. Evidence and owner report in `cartograph-reviews/2026-11-19-defect-remediation/`. M17 is unchanged: in progress, not accepted. |
| 2026-11-17 | On `feature/m17-site-film`, stacked on `feature/m17-site-walkthrough` (#103), built in a worktree because another session holds the main checkout. The owner asked for moving graphics rather than a video, so the commercial embed was replaced before merge and its ~18 MB of media never entered history. Three Vue components in `docs/.vitepress/theme/graphics/`, drawn in the browser: `OriginStory`, the film's opening as a scroll-driven stage on the landing page (a 90s monitor typing `hello.c`, 2004, 2014, the switch-off, then today's problem); `TraceChain`, the README's real Airflow trace hop by hop with its verbatim evidence, on the landing page and the resolver and graph pages; `EdgeField`, the M08 counts as 14,932 dots (one false positive, 3,711 hollow; positions marked illustrative), on the landing page and in the M08 report. Each renders finished without JavaScript and does not animate under reduced motion; loops are confined to the landing page, which has a pause control, and docs pages play once. A graphic that has not entered view waits, which was observed when the preview pane was hidden. A "routes merge into one" graphic was rejected: `{id}` and `${id}` stay distinct (canonical-routes). Checked in the preview at 1440 and 375 px; build and link check pass. Not checked: reduced motion, by eye. M17 is unchanged: in progress, not accepted. |
| 2026-11-13 | On `feature/m17-site-walkthrough` (based on `908e289`, `upstream/main` before #99: the fork's OAuth token may not push #99's workflow change), two films for the launch, rendered with Remotion from code in a new `video/` directory, outside the docs build. The Walkthrough (~2 min) tells how Cartograph grew, milestone by milestone, then shows what it reads, the graph, the real Airflow trace, the M08 figures drawn as 14,932 dots, and the principles. The Commercial (~84 s) opens on a 90s tape, goes through the decades, then covers the problem, what Cartograph does, how, what it holds to, and a vision line ending on the tagline. Its copy is from the README and site, it shows no figures, and the vision line is new wording, written for the owner to confirm. All sound is synthesised by `video/audio/synth.py`: no samples or downloads. Checked by stills of every scene, and by measuring the mixes, which do not clip; nobody has listened to the audio yet, and it is not placed on the site. Committed as `66a7254`. M17 is unchanged: in progress, not accepted. |
| 2026-11-01 | Correctness recovery, round 2 (pending review): BUG-0003 (an unknown client segment accepted as equal to a route literal; 16 wrong or unverifiable edges on `908e289`, 14 more exposed by #96) fixed here; BUG-0004 (client-named receiver with a bare-word argument observed as a request; about 210 false observations, 2 wrong edges) on `fix/m17-python-client-literal`; BUG-0005 (method evidence outranking path specificity) on `fix/m17-matcher-specificity`, stacked here. Each fix reproduced first, with regression tests that fail without it; each branch: fmt, clippy, workspace tests, validator 98/100 and gates 9/9 clean; a local merge of #96 and all three passes 1,214 tests. Measured on the 17-repository corpus against `908e289`/`7df7058`. Confirmed, not fixed: application identity (production joined to test-only routes; ADR-0022 drafted for owner review), `stream.get('/Subtype')`-style observations, two Django converters in one segment. PR #96's composition independently re-derived: 315 of 318 routes agree, 3 explained. Validation batch 2 (SurfSense, Tracecat) now exposed. M17 is unchanged: in progress, not accepted. |
| 2026-10-30 | BUG-0002 RESOLVED on `fix/m17-django-url-include` (pending review): a Django `include()` is recorded as a mount, not a route whose handler is `include`, and `UrlConfIndex` serves each URL-conf entry under the prefixes that mount it (dotted, imported and spread modules; imported, local and inline lists; anchored-literal `re_path`), refusing on anything unreadable. Found out of sample by the 2026-10-30 large-codebase assessment of `908e289` (F4). 14 regression tests; workspace 1,200 passed, 0 failed, 32 ignored; gates 9/9; docs build and links clean. 17 assessment repositories, release builds before → after: Plane `http-call` 2 → 263 (production frontend calls accepted 2 → 236), Label Studio 188 → 400 (54 `include` edges and 9 crossed mismatches removed), Paperless 0 → 9; the other 13 unchanged edge for edge. Exposed, not fixed: the matcher accepts an unknown segment against a route literal (4 new false Paperless test edges; 14 such matches across the three repositories). Owner decisions pending on test isolation (F-003/F-004) and the query lifecycle (F-009). M17 is unchanged: in progress, not accepted. |
| 2026-10-29 | BUG-0001 RESOLVED on `fix/router-alias-resolution` (pending review): a router imported under an alias is looked up by the name its module declares, so its inclusion and prefixes are no longer dropped. Found out of sample on polarsource/polar `773cfcf` by the 2026-10-28 diligence audit of `c34d98f`. Three regression tests fail without the fix and pass with it; workspace 1,186 passed, 0 failed, 32 ignored; gates 9/9. Polar, release builds before → after: `http-call` 79 → 1,736, cross-language 4 → 322, unmatched calls 2,143 → 253, back-office tests joined to public handlers 20 → 0. Airflow (M08 dataset still exact), Onyx and the FastAPI template unchanged; AutoGPT +7 correct, 0 lost. Composing the prefix passed to `app.include_router` was implemented, measured and withdrawn: counting test applications as parents cost 15 correct AutoGPT edges (8 ambiguous, 7 unmatched) for 14 gained; it needs an application model. M17 is unchanged: in progress, not accepted. |
| 2026-10-28 | On `feature/m17-site-perf` (stacked on `feature/m17-site-logo`), the landing page's motion made cheap. Measured first with a frame-timing probe that drives headless Chrome over the DevTools protocol, before and after. The main thread was busy 345–445 ms of every second at rest, and 66–100% of frames were late with the CPU slowed 4×. Causes found: the scroll handler interleaved reads and writes (a forced layout per element per frame), the rising panels' inherited CSS variable restyled most of the page per frame, canvases drew at 120 Hz with ~560 `fillText` glyphs, the dot fields recomputed fixed geometry per dot per frame, inline-SVG loops ran off screen, and the marquee called `getAnimations()` every frame. After the fixes: 99–144 ms/s at rest, and 0–0.3% of frames late at rest with the CPU slowed 4×. M17 is unchanged: in progress, not accepted. |
| 2026-10-28 | On `feature/m17-site-logo`, the site's generic "share" icon gave way to Cartograph's own mark: a square node and a round node joined by an edge bent into a check, inside survey brackets. It was chosen from three concepts the owner compared. It builds itself, answers hover and keyboard focus, and idles only on the landing page, which has a pause control. It is in the header, the hero badge, the docs navigation (new) and the favicon. Checked in the preview: hover, focus-visible, "Pause motion" (every animation `none`), no idle on docs pages, both docs themes, favicon at 16/32/64 px. On the same branch, a loading screen in the order the owner set out: the mark builds in the middle, the name writes out, the name retracts to the mark, and the mark alone moves into the header, where the name writes out again before the globe and headline arrive. It plays on a full load of the home page only, is skipped by any input, by "Pause motion" and by reduced motion, and a head-script timer clears it after 8 s if anything fails. Found while verifying: the hand-off landed 0.5 px off because `offsetLeft` rounds; fixed, it lands exactly. M17 is unchanged: in progress, not accepted. |
| 2026-10-28 | The orbit labels still looked like they shook after #89 was deployed. Found on `fix/m17-orbit-pill-glyphs`: far-side labels were drawn under the globe, so its flickering glyphs crossed their text (9.6% of a far pill's pixels changed per frame), and near-side pills were only 92% opaque. Every label is now an opaque pill drawn last, with the far ones dimmed; at most 0.06% of any pill's pixels change per frame. M17 is unchanged: in progress, not accepted. |
| 2026-10-28 | On `feature/m17-site-idle`, the home page's two dot fields gained idle motion: a radar sweep in the field, a sonar pulse in the dome, and a crosshair that surveys the dots while the pointer is away. Nothing new is drawn over content in a clearing: 0 pixels inside either content box over 24 samples each. The first pulse faded before it reached the dense ring and lit at most 4% of the dots; fixed, it peaked at 78% before its glow was narrowed. Found while verifying: the app's preview browser can deliver no animation frames for seconds after a navigation (0 frames to a bare `requestAnimationFrame` counter), which looks like a canvas that never draws. M17 is unchanged: in progress, not accepted. |
| 2026-10-27 | Fixed on `feature/m17-site-orbit-pills`: the globe's orbit labels shook inside their pills. Root cause, measured in the preview: canvas text snaps to whole device pixels vertically while the pill's outline moves smoothly. Each label is now one pre-drawn image placed on whole device pixels. M17 is unchanged: in progress, not accepted. |
| 2026-10-27 | Home page reworked on `feature/m17-site-statement`. The governing principle is now set large in an animated box over the halftone field, and the footer dome's empty half holds "Try it": the install command and links. The hero's drifting constellation became a rotating globe of code glyphs. Edges run from it to the taglines, it spins faster on scroll, and its orbit carries the benchmark figures the README publishes. A frame first took 9–14 ms to draw in the preview, and about 2 ms after glyphs were batched by font and colour. Rejected along the way: a full visual redirection away from the reference site, and a static mark in place of the constellation. M17 is unchanged: in progress, not accepted. |
| 2026-10-27 | Found why cartograph.co.in still showed the old site after #82–#84 merged. Vercel serves the domain, last deployed 26 Oct 20:09 UTC from a build for `/`, and no Vercel project is connected to this repository. The docs workflow deploys only to GitHub Pages, which is current. On `fix/docs-site-base`, the site base is now read from `CARTOGRAPH_SITE_BASE` (default `/cartograph/`), so a host serving a domain's root can build from `main`. Built and link-checked at both bases. Connecting the domain to this repository's build needs whoever owns the Vercel project or the DNS. Not done here. M17 is unchanged: in progress, not accepted. |
| 2026-10-27 | Development environment set up on Windows 11 from a zip of a contributor's clone. The workspace, desktop, benchmark and docs checks all passed there. Live docs site audited: no broken links among its 52 pages, 58 assets, 626 anchors and 55 external links. PR #82 (home page and theme) merged. An AgentOS review of it (`ui-reviewer`, `docs-reviewer`, QG-002) found WCAG 2.1 AA failures: focus-ring and text contrast, five invisible tab stops, an unpausable marquee, and a panel clipped at 761–960px. It also found a development README that did not say where the theme lives. All are fixed on `feature/m17-site-review`. The same branch then gave the home page motion (scroll-linked, written without an animation library, stopped by reduced motion and a "Pause motion" control), and replaced bare addresses with named links. A third branch, `feature/m17-site-icons`, stacked on it: the step icons build themselves and then idle, and the halftone caption is typed into a drawn box. Found, not fixed: the root `AGENTOS.md` gives the validator as 99/100, but a clone scores 98/100, because `agentos/.gitignore` excludes `production_validation/productivity_metrics.csv`. M17 is unchanged: in progress, not accepted. |
| 2026-08-31 | Development environment reconstructed on Windows 11 from GitHub alone (no SSD, no prior machine). Found M09 merged but never accepted, and a Windows privacy defect that made its gates fail: redaction gated on `Path::is_absolute()`, which misses drive-less rooted paths, leaking them into serialised JSON and stderr. Fixed under PR #16 with six regression tests; analyser untouched. M09 accepted at `e8416f9` (`cartograph-m09`), folding PR #16 in per the M07 precedent. M10 unlocked and **not** started, per RULE 025. |
| 2026-08-19 | M01 accepted (`cartograph-m01`), M02 executed: Python extractor into the shared fact model, route observations, 47 new tests, benchmarks, three smoke corpora. `RouteFramework` corrected to `RouteDeclarationStyle` after Flask's repo disproved the framework label. PR #3 opened; stopped per RULE 025. |
| 2026-08-19 | M00 checkpoint semantics repaired (ADR-0010: provisional rc tags vs accepted tags; premature cartograph-m00 retired, rc1 created at exact PR head). M01 executed: tree-sitter TS/TSX extractor, fact model, diagnostics, CLI `parse`, 22-category fixture corpus, 82 tests, criterion group, two real-repo smoke tests. PR opened; stopped per RULE 025. |
| 2026-08-18 | M00 executed end-to-end: workspace, domain model, graph, CLI, testkit, AgentOS vendored + adapted, governance docs, gates, CI, PR opened. Stopped per RULE 025. |
