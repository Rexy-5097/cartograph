---
id: ART-BUG-0012
title: "BUG-0012 A class-based view's queryset produced no ORM access"
version: 1.0
status: in-review
owner: qa-reviewer
created: 2026-12-14
modified: 2026-12-14
related_adr: None
related_standard: standards/testing.md
related_checklist: QG-007
related_workflow: bug_fix.md
related_agent: qa-reviewer
---

# Bug Report: BUG-0012

Upstream issue: Rexy-5097/cartograph#126.

## Description

ORM access discovery (`crates/cartograph-resolver/src/orm.rs`) recorded a
`Model.objects.…` call only inside a function or method. A Django REST
Framework view names its model on the class, `queryset = Company.objects.all()`,
often on a mixin it inherits. Those assignments are at class scope, so they
were recorded with no handler and dropped. A request that reached a
class-based view stopped at the view, one hop short of its table.

## Observed vs Expected Behavior

| Written | Observed | Expected |
|---|---|---|
| `class V: queryset = M.objects.all()` | no edge | `V` (class) → `M` |
| `class V(Mixin, ListAPIView)`, `Mixin` assigns `queryset` | no edge | `V` → `M`, evidence names `Mixin` |
| `class V(ListAPIView, Mixin)` | no edge | no edge: the library base comes first in the MRO and may assign `queryset` itself |
| `queryset = models.M.objects.all()` | no edge | `V` → `M`, through the import of `models` |
| `queryset = wrap(M.objects.all())` | no edge | no edge |
| diamond `V(Left, Right)`, both from `Base` | no edge | the class C3 order reaches first |

## Diagnostics

- **Affected File(s):** `crates/cartograph-resolver/src/orm.rs`
  (`OrmAccessSite`, `AccessOwner`, `InheritedQueryset`,
  `discover_accesses_tracked`, `class_queryset_sites`, `own_queryset`,
  `inherited_queryset`, `linearize`, `merge`, `resolve_base`,
  `add_access_edges`), `crates/cartograph-resolver/src/handlers.rs`
  (`resolve_reference_tracked`).
- **Environment details:** Windows 11, upstream `main` `8d0e126`.
- **Severity:** Severe. On InvenTree no class-based view had an ORM edge, so
  no request could be traced to a table, though the README presents
  route-to-table as supported.

Found on 2026-12-09 evaluating `inventree/InvenTree@d96174c`: 149 class-level
`queryset = <Model>.objects…` lines in `api.py` files and no edge from any of
them. On a ground-truth sample of 30 API views with 38 view-to-model links,
none was found at the view.

## Fix

A class whose body assigns `queryset` once, to a value that starts with
`Model.objects.<method>(…)` for a known model, is an accessor of that model.
The site is recorded with `owner: Class { line }`, and its edge starts at a
`Class` node at the declaration: identity `(kind, name, file)` makes it the
node a URL conf's `View.as_view()` resolves to. The call is claimed by the
class so it is not recorded again as a module-scope access.

A class with no `queryset` of its own takes the first assignment in its C3
method resolution order. Bases resolve through the class's file, bare or
dotted, across files. A base that does not resolve to a class in the
repository is opaque. If an opaque base comes before any assignment, nothing
is inherited, and the same holds for an unreadable assignment, a cycle, an
inconsistent order or a chain deeper than 24. Every file read is recorded in
the access's `ResolutionContext`, so the per-file access cache is invalidated
when a mixin or model changes. `resolve_reference` gained a tracked twin for
this, and the untracked form now delegates to it.

### Independent review (RULE 024)

One Sonnet reviewer, findings confirmed with probe tests. Fixed, each with a
regression test:

- A class declared twice in one file was read twice and merged into one
  node; a twice-declared base was read at its first declaration. Such classes
  are now refused as views and as bases (`declared_once`).
- A `queryset` override the parser did not record (under `if`/`try`, or a
  `def`/`@property queryset`) let the base's queryset be claimed. The parser
  now records a conditional class-body `queryset` with no value, and any
  member named `queryset` other than one plain assignment is unreadable.
- A class inside a function or class took its call from the enclosing
  function. Only module-level classes are read now.
- `A.objects… if c else B.objects…` was read as `A`. A second manager call in
  the value that is not an argument of another call now makes it unreadable; one inside a `Prefetch(...)` does not. A first rule, any second call, refused Paperless-ngx's `WorkflowViewSet`, whose chain prefetches through `Prefetch(queryset=…)`.
- `linearize` was exponential on a ladder of diamonds (47 s at depth 20). Each
  class's order is now memoised per file; depth 22 runs in milliseconds.

No cache-dependency gap was found.

### Performance

Measured after the review, Sentry ran 1.8 times slower than `main` (436 s
against 243 s). `ModuleIndex::resolve_python_module` compared every
repository path with each candidate, formatting a string per path, and the fix
resolves every class base through it. The index now keeps each path under its
`/`-anchored suffixes (`by_suffix`), which answers the same question in one
lookup. Output is byte-identical on all six repositories; warm, Sentry takes
26–44 s against `main`'s 222 s and Plane 2.7 s against 8.8 s.

## Verification

- Regression tests in `crates/cartograph-resolver/tests/orm.rs` (own,
  chained, wrapped, non-model, inherited across files, library base first,
  C3 diamond, unreadable and cyclic, module-qualified model and base,
  dependency recording, graph edge from the class to the table) and
  `crates/cartograph-cli/tests/cli.rs`
  (`trace_reaches_the_table_through_a_view_class_queryset`).
- Six repositories, `main` vs the fix: no existing edge changed in any. Edges
  were added to InvenTree (232 class edges, 31 of 69 HTTP edges now end at a
  view with a model), Label Studio (64) and Paperless-ngx (18); Plane, Redash
  and Sentry gained none. A 20-edge sample of the added edges was checked by
  hand against the source: all correct.
- InvenTree ground truth (30 views, 38 links): 25 found at the view (was 0),
  none wrong. The 13 not found are 11 calls inside methods and 2 querysets of
  third-party models Cartograph does not treat as models.

## Known limits

- `serializer_class` → `Meta.model` is not read.
- `get_queryset()` and other methods stay accesses by the method, not the
  class (ADR-0011: two classes in one file share a method's node).
- `queryset = M.objects.all() if c else None` is read as `M`.
- A base bound by both a local class and a star import is taken as the local
  class (review finding, plausible, not confirmed).
- `models.M.objects` is followed only in a class's `queryset`, not inside
  functions.
