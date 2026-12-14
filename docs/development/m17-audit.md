# M17 analysis audit

The integration branch starts at upstream `11a90e6` and includes the existing
discovery work in #137 and Django URL configuration work in #136. The results
below describe the combined checkout. M17 remains in progress.

## Verification Findings

The rows are ordered by implementation difficulty. The numbers refer to the
original audit. Findings 6 and 12 describe the same missing comparison.

| Difficulty | Finding | Reproduction and outcome |
|---|---|---|
| Low | 13. Stale version | A rebuild still showed `cf354d5` on `a15657f`. The build script now watches the active Git ref. A subsequent rebuild reported `b1102cd` on `b1102cd`. |
| Low | 10. Diagnostics | Two recoverable parser warnings previously absent from match output now appear in both text and JSON. |
| Low | 11. Test traffic | Match JSON identifies test paths per observation and counts HTTP edges from those paths. This is a naming convention. Unmarked files can also be tests. |
| Medium | 5. Strict parsing | With two invalid UTF-8 inputs, match and diff went from exit 0 to 7. Either diff input can trigger exit 7. Recoverable syntax errors remain diagnostics. |
| Medium | 4. Discovery | The fixture with a Python package under build went from zero to one observed route and one HTTP edge after integrating #137. |
| Medium | 2. Bare fetch | A bare string request to a POST-only endpoint went from one accepted edge to zero. Explicit POST still matches. A missing method stays undeclared. |
| Medium | 6 and 12. Contract changes | Renaming both ends of /orders to /purchases went from three unchanged relationships to one changed and two unchanged. Moving lines alone stays quiet. |
| High | 1. Axios | The base /v2 with /orders went from one wrong handler to one correct /v2/orders handler. Local module-level const instances are supported. Dynamic bases, shadowed instances and uncertain overrides are refused. Cross-module instances, interceptors and later defaults mutations remain outside this proof. |
| High | 3. Python helper | A handler returning helper() used to stop at the handler. The trace now reaches the orders table through the helper. This covers direct returns through unique synchronous helpers in one module, up to four hops. Aliases and indirect dispatch remain outside scope. |
| High | 8. FastAPI | Follow literal application mounts and dotted router imports. A settings default produces a refused candidate, never a confirmed edge. |
| High | 7. InvenTree | Follow imported string enums through a narrow conditional URL prefix helper. A second argument resolves to the detail path through the helper's detail branch, taken as supplied (#125). A third argument, unresolved imports and other substitutions remain unsupported. |
| Research | 9. Calibration | Match JSON explicitly sets confidence_calibrated to false. Priors and acceptance thresholds are unchanged. Independent labels for the currently unverifiable cases are still needed. See the [measurement policy](../benchmarks/m08-confidence-policy.md). |

## Real repositories

Run `cartograph match <checkout> --json` on each checkout. Counts describe
observations and accepted relationships. They do not measure precision or recall.

- InvenTree `d96174c` had 14 HTTP edges on the upstream plus #137 baseline,
  all from test paths. Resolving enum helpers made 79 previously unsupported
  calls comparable and produced six additional matches. With #136 integrated,
  the result was 69 HTTP matches, including 20 from test paths. The 157
  frontend calls outside test paths split into 49 strong matches, 30 without
  a match and 78 unsupported. The earlier branch used a different discovery
  policy and had a different denominator. Inspected examples included the
  version, license, parts, and stock transfer endpoints. Django methods can
  still be undeclared. Two ambiguous calls produced no HTTP edge.
- Full-stack FastAPI template `162344d` had 23 generated SDK requests with
  no candidate and 63 other unsupported observations. All 23 SDK calls now
  show refused candidates under the declared settings default. Zero become
  HTTP edges. In a temporary copy of backend/app and the generated SDK,
  replacing the variable mount with the literal /api/v1 produced 15 exact and
  eight strong matches. This separate experiment isolates the mount.
- AutoGPT `601093d` retained the same 441 accepted HTTP matches as the saved
  alias run during the application-mount check. Compared the client file,
  line, client path, server path and server file. No accuracy claim follows.

## Checks and review boundaries

The local Windows run used the Makefile commands directly because Make was
unavailable. Formatting, Clippy with warnings denied, the Rust workspace
(1,469 passed and 32 ignored), desktop tests (203 passed), benchmark helper
tests including calibration, and all nine quality gates passed.
QG-008 still checks the registered historical milestone and does not grant
M17 acceptance. AgentOS validation returned success with three readiness
warnings for missing productivity metrics, pre-commit configuration and
devcontainer configuration.

Regression tests cover a matched path, a missing method, competing routes,
a wrong verb, invalid files, duplicate declarations, dynamic settings,
and moved lines. New resolution uses local syntax and existing import
resolution. No new dependency or network access is required. No performance
benchmark was run. Existing match fields remain, with additive diagnostics
and a new diff field token in the pending 1.3 schema.
