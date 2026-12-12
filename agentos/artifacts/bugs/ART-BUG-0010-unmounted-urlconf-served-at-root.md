---
id: ART-BUG-0010
title: "BUG-0010 A Django URL list nothing visibly mounted was served at the root"
version: 1.3
status: in-review
owner: qa-reviewer
created: 2026-12-09
modified: 2026-12-10
related_adr: None
related_standard: standards/testing.md
related_checklist: QG-007
related_workflow: bug_fix.md
related_agent: qa-reviewer
---

# Bug Report: BUG-0010

Upstream issue: Rexy-5097/cartograph#122.

## Description

`UrlConfIndex` (`crates/cartograph-resolver/src/urlconf.rs`) placed a module
that nothing visibly mounts at the root, and the matcher joined requests to it
there. Three gaps made that wrong.

1. **A dotted mount resolved to nothing.** `include(part.api.part_api_urls)`
   after `import part.api` is an `IncludedUrlConf::Name` with a dot. It
   resolved to `Target::Unknown`, which mounts nothing, so the list it mounts
   looked unmounted.
2. **Splices were not mounts.** `urlpatterns = [...] + api_urls`,
   `urlpatterns += api_urls` and `urlpatterns.extend(api_urls)` mount a list
   with no prefix, but only a `*spread` inside a list literal was recorded.
3. **Unmounted meant served at the root.** A module that looked unmounted was
   joined to requests at its placed path whether or not it could be a root
   URL conf. Django serves a module on its own only as `ROOT_URLCONF`, which
   binds `urlpatterns`. So was an entry under a mount whose prefix is a regex
   or a variable, which reads that prefix as empty.

## Steps to Reproduce

```python
# InvenTree/urls.py
import company.api
apipatterns = [path('company/', include(company.api.company_api_urls))]
urlpatterns = [path('api/', include(apipatterns))]

# company/api.py
supplier_part_api_urls = [path('', SupplierPartList.as_view())]
company_api_urls = [path('part/', include(supplier_part_api_urls))]
```

```ts
// a client whose `/api/` base was not read
axios.get("/part/");
```

Run `cartograph match` on the tree.

## Observed vs Expected Behavior

| | Observed | Expected |
|---|---|---|
| `include(company.api.company_api_urls)` after `import company.api` | mounts nothing | mounts that list under `api/company/` |
| `SupplierPartList` | placed at `part/` | placed at `api/company/part/` |
| `GET /part/` | strong edge to `SupplierPartList` | no edge |
| `include(api.urls)`, `api = DefaultRouter()` | mounts nothing | mounts nothing (unchanged) |
| `urlpatterns += api_urls` | mounts nothing | mounts the list with no prefix |
| a list module mounted by a call, `include(api.get_urls())` | placed and joined at the root | placed as before, marked, never joined |
| an unmounted module that binds `urlpatterns` | root | root (unchanged) |

## Diagnostics

- **Affected files:** `crates/cartograph-resolver/src/urlconf.rs`,
  `crates/cartograph-parser/src/python.rs`,
  `crates/cartograph-resolver/src/matching.rs`,
  `crates/cartograph-resolver/src/canonical.rs` (the
  `MountPrefixUnknown` note), `crates/cartograph-pipeline/src/pipeline.rs`,
  `crates/cartograph-cli/src/match_cmd.rs` and `summary_cmd.rs`,
  `crates/cartograph-desktop/src/report.rs`, `desktop/src/browser/`
  (`model.ts`, `gaps.ts`, `plain.ts`) and `experiment/tui/src/render.js`.
- **Environment:** release builds on Windows 11; `inventree/InvenTree@d96174c`.
- **Severity:** Critical — false HTTP edges presented as established.

Found on 2026-12-09 evaluating `inventree/InvenTree@d96174c`, which Cartograph
had never been run on. 3 of its 14 HTTP edges were wrong:

- `src/frontend/tests/helpers.ts:168` `GET /part/` → `SupplierPartList`
  (`company/api.py:565`), which is served at `/api/company/part/`;
- `src/frontend/tests/pui_sso.spec.ts:29` and `:80`, `/user/` →
  `UserSettingsList` (`common/api.py:1993`).

Two more, `/barcode/` and `/plugins/{}/activate/`, reached the right view only
because the client and the route both lacked the same `/api/`.

**Four rounds before this one.**

1. Marking unknown-prefix entries `Unsupported`, so the route index dropped
   them. Measured, that promoted rivals into edges: InvenTree's `GET /` became
   a match to a test URL conf.
2. The first fix reviewed (v1) treated a dotted include as an *opaque* mount
   and kept every entry below an unknown link at its bare written path. An
   independent review (five lenses, 48 confirmed findings) showed both moved
   routes away from where they compete: a test URL conf including the root
   conf by module lost every edge in the project, a local router named `api`
   made an unrelated `api/urls.py` ambiguous, and an entry moved from
   `items/all/` to `all/` stopped rivalling a less specific `items/<slug>/`,
   which then became a Strong false edge.
3. The second fix (v2) kept every entry's placement exactly as the baseline
   placed it and only added a mark. A second independent review (four lenses,
   every finding checked by a skeptic) found that placement itself had to
   change, and that the first `int` rule was too broad:
   - a module two test confs splice was "mounted twice", so it was placed as
     written and every route under it was refused, although both chains
     agree;
   - InvenTree's `test_serializers.py` ends with `urlpatterns +=
     backendpatterns`, so a production list gained a second, test-only parent
     at the root and could be joined there;
   - two imports binding the same name made it resolve to nothing, where
     Python takes the last;
   - generated API clients send `{id}` as written, and the `int` rule refused
     it, dropping correct edges and promoting a `slug` rival into a false
     one.
4. The third fix (v3) answered those. A third independent review (four
   lenses, a skeptic per lens) found that its own new rules opened three new
   paths to a wrong result:
   - a test module's mounts were dropped only when production mounted the
     same module or list, so a test conf splicing a list production reaches
     only through its module (`urlpatterns = format_suffix_patterns(
     item_urls)`) moved that list to the root, and two test confs wrapping the
     root conf under `testing/` agreed it away from the root;
   - the last import before a mount was taken as the binding, so in
     `try: import ee.urls as edition_urls` / `except ImportError: import
     ce.urls as edition_urls` the fallback was composed and the module Python
     really imports looked unmounted, and was joined at the root;
   - a local list's first assignment was mounted wherever it sat, so
     `urlpatterns = [path("api/", include(urlpatterns)), ...]` after an
     import mounted the root conf inside itself and refused every route in
     it.
   It also found the `int` rule dropping correct edges (DRF's `5.json`,
   `<int:year>-<int:month>`) and leaving one false edge where an `int` route
   ranked first over a rival. The fix below (v4) answers each.

## Fix

- **A name in `include(...)` is read through every binding in force at the
  mount.** For a dotted name, the first part's bindings are the module-level
  imports before the mount (`import_bindings`): `import a.b`, `import a.b as
  c`, `from p import c` and relative forms bind a module, and the name is then
  that module or a list in it. For a bare name they are also every list the
  file assigns to it before the mount, never the assignment that holds the
  mount (`local_lists`). For a mount written inside a function every
  module-level binding counts, since Python reads it at call time. When there are several — an import and an assignment,
  or two imports in `try`/`except ImportError` or `if`/`else` — every one is
  mounted: this analysis does not tell branches apart, and mounting one would
  leave the other looking like a root. An import inside a function or class
  binds nothing at module level, and no longer makes a file-wide lookup
  ambiguous. A first part the file declares is an object and mounts nothing,
  as before; so is a later part the package before it declares, or binds by
  an import to anything but that submodule (`dotted_target`).
  `<module>.urlpatterns` is the whole module. A module that would include
  itself, or a list holding its own mount, is a misreading and mounts nothing.
- **Splices are mounts.** The parser records `urlpatterns = ... + name`,
  `urlpatterns += name`, `urlpatterns.extend(name)` and `urlpatterns = name`
  at module scope as empty-prefix mounts, as it records spreads, and reads
  tree-sitter's parse of a lone `[*a.b]` as a spread.
- **Test modules never place production code.** `UrlConfIndex::build` drops
  every mount written in a test module (`is_test_module`: a `tests` or `test`
  directory, Django's `test*.py`, `*_test.py`, `*_tests.py`, `conftest.py`)
  of a production module or list that production also mounts. Production code
  only test modules mount under a non-empty prefix serves `[None]`
  (`serving_at`), so its entries are marked.
- **Placement composes where the mounts agree.** `UrlConfIndex::prefix_for`
  places an entry under the prefix every chain of visible mounts agrees on;
  chains that disagree, or one that cannot be read, leave it as written, as
  before.
- **Every serving path is listed, and the placement checked against them.**
  `UrlConfIndex::serving_prefixes` lists every prefix the entry can be served
  under, one per chain, with `None` for a chain through an unreadable prefix, a
  cycle, more than twelve mounts, or a module nothing visibly mounts that binds
  no `urlpatterns` (assigned, imported, or star-imported up to four modules
  away). More than 64 distinct prefixes are `[None]`. Each walk keeps what
  every place resolved to, so a module many chains pass through is walked once.
  `mark_unknown_prefix` adds `NormalizationNote::MountPrefixUnknown` when the
  placement is not one of them.
- **The matcher refuses a marked best candidate.** `match_client` turns an
  `Exact` or `Strong` result whose best candidate carries the note into
  `Unsupported` with `UnsupportedReason::RoutePrefixUnknown`, keeping the
  candidates. The marked route still rivals where it is placed, so a tie stays
  `Ambiguous` and a less specific route behind it is not promoted.
- **A call is never joined to an `int` parameter that faces a literal with no
  digit.** `int_converter_refuses` finds an `int` parameter facing a client
  literal with no ASCII digit and nothing that may be a placeholder (`{`, `<`,
  a leading `:`). When it refuses every candidate the call is `NoMatch`, with
  no candidate; when it refuses the best of an `Exact` or `Strong` result, the
  call is `Ambiguous`, candidates kept. Neither promotes a rival. Composing
  InvenTree's part API under `api/part/` exposed the need (see Measurement).
  In the CLI's parser fixtures it also removes one false edge, `POST
  /orders/from-unknown-object` to `/orders/<int:pk>/`, and the fixture call
  `widget.get("/orders/latest")`, which only reached the same route that way,
  became `widget.get("/orders/42")`, so the goldens keep their fork.
- `pipeline::resolve` marks every route it normalises. The call in
  `incremental.rs` is in its test-only `profile` module, which copies the
  pipeline's wiring for timing; the incremental engine itself resolves through
  `pipeline::resolve`.
- The text `match` output names the route and handler behind a
  `RoutePrefixUnknown` refusal, and the summary describes `unsupported` as
  "could not be linked safely". The desktop interface and the terminal
  interface label `Unsupported` "Can't be linked safely", which covers both a
  client that could not be compared and a route not known to be served there.
  The desktop's findings count a request to another host apart from one whose
  address cannot be read.

## Verification Test

- **Regression test paths:** `crates/cartograph-resolver/tests/urlconf.rs`
  (from `INVENTREE` on), `crates/cartograph-resolver/tests/matching.rs`
  (the three `int` tests), `crates/cartograph-parser/tests/python_extraction.rs`
  (`splicing_a_list_into_urlpatterns_mounts_it_with_no_prefix`),
  `crates/cartograph-pipeline/tests/urlconf_marking.rs`,
  `crates/cartograph-cli/tests/cli.rs`
  (`a_route_prefix_unknown_refusal_names_the_route`), and in `desktop/`,
  `gaps.test.ts` and `plain.test.ts` (the `RoutePrefixUnknown` cases).
- **Test command:**
  `cargo test -p cartograph-resolver --test urlconf --test matching -p cartograph-parser --test python_extraction -p cartograph-pipeline --test urlconf_marking -p cartograph-cli --test cli`,
  and `npx vitest run` in `desktop/`.

Each part of the fix was switched off in turn: 46 mutants, applied one at a
time to the source, with the resolver, parser and pipeline tests run against
each. The script was a scratch file, so the mutants are described here:

| Switched off | A test that fails |
|---|---|
| a module nothing mounts is a root only if it binds `urlpatterns` | `an_entry_mounted_by_something_unresolved_is_never_joined_to_a_request` |
| an imported `urlpatterns` as root evidence | `a_conf_that_imports_urlpatterns_can_be_the_root` |
| following a star import | `star_imports_are_followed_four_deep_and_a_cycle_ends` |
| following it only to a module that binds `urlpatterns` | `star_imports_are_followed_four_deep_and_a_cycle_ends` |
| ignoring an import inside a function, as root evidence | `an_import_inside_a_function_is_not_root_evidence` |
| ignoring an import inside a function, as a binding | `an_import_inside_a_function_does_not_bind_an_include_name` |
| composing a dotted name | `a_dotted_include_composes_through_every_import_form` |
| refusing a first part the file declares | `an_imported_name_rebound_to_an_object_mounts_nothing` |
| refusing a later part the package declares | `a_package_attribute_in_the_middle_of_a_dotted_include_is_an_object` |
| refusing a later part the package rebinds by import | `a_package_attribute_rebound_by_an_import_is_not_its_submodule` |
| a namespace package's `from . import api` read as its submodule | `a_package_attribute_rebound_by_an_import_is_not_its_submodule` |
| `<module>.urlpatterns` as the whole module | `a_dotted_include_composes_through_every_import_form` |
| `import a.b as c` binding `c` | `imports_that_are_alternatives_mount_every_module_they_bind` |
| only imports before the mount binding it | `only_the_bindings_before_a_mount_are_mounted` |
| every import binding mounted, not the last only (v3) | `imports_that_are_alternatives_mount_every_module_they_bind` |
| the imports mounted beside a local list | `a_name_bound_by_an_import_and_an_assignment_mounts_both` |
| the local list mounted beside the imports | `only_the_bindings_before_a_mount_are_mounted` |
| only an assignment before the mount binding it | `only_the_bindings_before_a_mount_are_mounted` |
| both guards against a list holding its own mount (each alone is covered by the other) | `a_list_that_includes_its_own_name_mounts_the_earlier_binding` |
| a module never including itself | `the_last_import_before_a_mount_binds_its_name` |
| placing where every mount agrees | `a_diamond_is_followed_through_the_place_both_chains_share` |
| dropping test modules' mounts of a module | `a_test_module_splicing_a_list_production_reaches_through_its_module_does_not_move_it` |
| dropping test modules' mounts of a list | `a_test_module_splicing_a_list_production_reaches_through_its_module_does_not_move_it` |
| keeping a test module's mounts of another test module | `a_test_conf_still_places_another_test_module` |
| Django's `test*.py` as a test module | `a_test_module_splicing_a_list_production_reaches_through_its_module_does_not_move_it` |
| following every mount, not giving up at two | `a_module_mounted_twice_is_marked_only_when_no_mount_serves_it_as_written` |
| an unreadable mount prefix as unknown | `an_unreadable_mount_prefix_or_a_cycle_marks_the_entries_below_it` |
| the twelve-mount depth limit | `a_chain_deeper_than_twelve_mounts_is_unknown` |
| the 64-prefix cap | `more_than_sixty_four_serving_prefixes_are_unknown` |
| the marking | `an_entry_mounted_by_something_unresolved_is_never_joined_to_a_request` |
| each of the four parser splice forms, and the alias | `splicing_a_list_into_urlpatterns_mounts_it_with_no_prefix` |
| the matcher's refusal | `an_entry_mounted_by_something_unresolved_is_never_joined_to_a_request` |
| the `int` rule | `a_call_only_int_routes_could_serve_with_a_digit_free_literal_is_no_match` |
| the `int` rule for the best candidate | `the_int_rule_never_promotes_a_rival` |
| judging only literals with no digit | `a_call_only_int_routes_could_serve_with_a_digit_free_literal_is_no_match` |
| leaving `{…}`, `<…>` and `:name` unjudged | `an_int_converter_still_binds_a_path_template_placeholder` |
| it removing candidates instead (v2) | `the_int_rule_never_promotes_a_rival` |
| the pipeline's call to `mark_unknown_prefix` | `an_entry_mounted_by_something_unresolved_is_never_joined_to_a_request` |

Two mutants survive by design: switching off what each walk keeps changes how
long `a_place_many_chains_pass_through_composes_to_one_prefix` takes, not its
answer.

### Round 5 (fourth review, v5)

The fourth review confirmed two ways v4 could make a false edge, and two ways
its test rule could:

- **Only the last local assignment was mounted** (A1, D4, critical). With
  `if`/`else`, `try`/`except` or `x = format_suffix_patterns(x)`, the other
  list stayed at the root and was joined there. Every assignment before the
  mount is now mounted (`every_local_assignment_of_a_mounted_name_is_mounted`).
- **A mount inside a function saw only earlier bindings** (D1, critical).
  Python reads the name at call time; every module-level binding now counts
  (`a_mount_inside_a_function_sees_every_module_level_binding`).
- **Production code only test modules mount became a root** (A2, A3, D2, D3).
  A reusable app its test conf mounts, or what a production `testing.py`
  mounts, was joined at its written path. It is now marked
  (`production_code_only_test_modules_mount_is_marked`, which replaces
  `test_confs_wrapping_the_root_conf_do_not_move_it`). The cost: a root conf
  that a test conf wraps under a non-empty prefix is marked too, where v4
  joined it at the root. None of the six repositories has that shape.

v5 was measured identical to v4 on all six repositories (0 differing
decisions, equal totals). The remaining fourth-review findings — a dead
binding composed under the mount (A4, documented as a known limit), the
package-rebind check against `import pkg.api` (A5), sequential rebinding (A6),
a star import after an explicit one (A7, pre-existing), the walk cache and
depth limit (C1, C3), test and doc wording (B1–B5, C2, C4–C8, D6) and a
slowdown on very large URL confs (D5) — are recorded in
`review122v4-result.json` and left as follow-ups under the one-review rule.
The mutation table above is v4's and was not rerun for v5.

## Measurement (release builds, `match --json`, `cf354d5` → fix)

| Repository | HTTP edges | Lost | Gained | Other totals |
|---|---|---|---|---|
| InvenTree `d96174c` | 14 → 20 | 5 | 11 | no-match 35 → 33, ambiguous 6 → 2, routes composed 208 → 249 |
| Plane, Label Studio, Paperless-ngx, Sentry, Redash | unchanged | 0 | 0 | every total identical |

- **Lost.** The three false edges, and `/barcode/` and
  `/plugins/{}/activate/`, which reached the right view only because the
  client and the route both lacked the same `/api/`.
- **Gained, all correct.** Eleven calls from InvenTree's own API tests now meet
  their routes where Django serves them: `/api/part/{pk}/` (four),
  `/api/bom/{pk}/` (two), `/api/action/` (four) and
  `/api/webhook/{endpoint}/` (one).
- **The `int` rule.** Without it, five more edges were gained, all false:
  `pricing/test_api.py` calls `/api/part/sale-price/`, which InvenTree's own
  `moved_path` helper serves (Cartograph does not read it as a route), and the
  literal was bound to `<int:pk>/` under the newly composed `api/part/`.
- **Other moves.** Five calls that lost their `/api/` base were ambiguous among
  fragments placed at the root and now match nothing. One call to
  `/api/part/category/{…}/` now sees its three real candidates, and four
  `/api/part/{pk}/…` routes whose `int` parameter faces `category`, which
  stay as rivals; it is ambiguous.
- **No refusal fired.** `RoutePrefixUnknown` occurs on none of the six
  repositories; unit tests and the pipeline test exercise it.
- **Against v3.** Every edge, status and candidate list is the same, on all
  six, and so is every total. The third review's shapes (test confs wrapping
  the root conf, imports in `try`/`except`, a list including its own name,
  DRF's `5.json`) do not occur in them; the regression tests pin each.
- **Against v2.** Every edge and every status is the same, on all six. Ten
  more InvenTree routes compose: its SCIM module's nine `path` entries and its
  catch-all `re_path(".*")`, mounted under `scim/v2/` inside
  `backendpatterns`, which `test_serializers.py` also splices. One ambiguous
  call to `/api/part/category/{…}/` lists seven candidates instead of three,
  because the `int` rule no longer removes candidates while others remain.
- **The first fix (v1) measured** 14 → 9 edges on InvenTree, composing 18
  routes. It removed the false edges by refusing, where v2 and v3 compose them
  correctly.

## Known limits

- A module that binds `urlpatterns` and is mounted only by something this
  analysis cannot follow (the legacy `url()`, an `include(...)` of a call, a
  dotted path that matches several files) is still a possible root, because
  settings are not read and nothing distinguishes it from the root URL conf.
- The check is per module, not per list: a list in a module that can be a
  root, or in a mounted module, takes that module's placement even when
  nothing mounts the list itself.
- Entries appended to a mounted list with `name += [...]`, `.append()` or
  `.extend([...])` are placed with the module; when it can be a root they are
  joined at their written path. This predates the fix.
- A splice is taken to reach the final `urlpatterns`; when `urlpatterns` is
  later wrapped (`urlpatterns = [path("api/v1/", include(urlpatterns))]`) the
  spliced list is placed at the root and not marked. Before the fix the splice
  was not read, and the list was placed there anyway.
- A marked entry rivals only where it is placed, so a generic route can still
  capture the path it is really served on. This predates the fix.
- Every assignment of a mounted name before the mount is mounted, so after
  `extra = [a]` and then an unconditional `extra = [b]`, `include(extra)`
  serves both lists although Python serves only `b`; this analysis does not
  tell a rebinding from an `if`/`else` branch.
- A test conf that mounts an app with no prefix is trusted: if production
  mounts that app only through something this analysis cannot follow
  (`include(settings.API_URLS)`), the app is placed at the root unmarked.
- Test modules are recognised by name only. What a production module named
  like one (`testing.py`) alone mounts is marked rather than joined.
- A name with several bindings at a mount mounts every one, including a dead
  one: `from shop.api import api_urls` followed by an unconditional
  `api_urls = [...]` mounts both lists, although Python serves only the
  second.
- A segment holding two converters (`<int:year>-<int:month>`) is read as one
  parameter named `year>-<int:month`. This predates the fix; the `int` rule
  judges only literals with no digit, so it does not refuse `2024-05`.
- `i18n_patterns` entries are placed without the language prefix and are not
  marked.
- Only Django URL-conf entries are checked. A `FastAPI` route under a router
  whose prefix is unresolved or ambiguous is still matched at its written path
  ([routers.md](../../../docs/resolver/routers.md)); that predates this fix.
- The note is not in any output. The refusal reason is (`match`, `trace`,
  `--json`), and the text `match` output names the refused route.
