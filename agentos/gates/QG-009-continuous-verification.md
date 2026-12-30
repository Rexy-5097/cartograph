# QG-009 — Continuous verification

**Enforces:** [RULE 026](../../PROJECT_RULES.md) ·
[Continuous Verification Protocol](../../docs/development/continuous-verification.md)

A milestone is not verified because its tests pass. It is verified when the
work was *checked as it was built*, adversarially, against real input — and
when the evidence of that checking survives in the repository.

This gate is deliberately not a file-existence check. Each condition below can
fail on a milestone that compiles, passes every other gate, and is wrong.

## When it checks

By the `status` of `current_milestone` in
`agentos/artifacts/project-state.yaml`:

| Status | Checked |
|---|---|
| `NOT_STARTED`, with no registered tests, no checkpoint entry and no unregistered test file | Nothing of the milestone's own; the gate says it is not started |
| `IN_PROGRESS` | 1 to 3. 4 to 6 read the milestone's `CHECKPOINTS.md` entry, which is written when the owner accepts the milestone; until it exists the gate prints that they are due at acceptance |
| Any other, or none | Everything |

The M07 benchmark's and the M08 calibration's artefacts are checked whatever
the status.

## What it checks

### 1. The current milestone has tests of its own

Read from `agentos/artifacts/project-state.yaml`. The milestone's declared test
files must exist and contain tests. A milestone that added behaviour without
adding tests fails here, and so does one in progress with none registered.

The files are declared in `MILESTONE_TESTS` in `run_gates.py`: the Rust
integration tests, `crates/*/tests/*.rs`. The gate keeps that table true. Every
accepted milestone must be in it, and every path in it must exist. A test file
in no milestone is counted as the milestone's in progress, and named in the
output; once that milestone is no longer in progress, it fails the gate.
Register it in the pull request that adds it.

### 2. Negative tests are present, in proportion

At least **one quarter** of the current milestone's tests must be negative —
asserting that something is *refused*: no edge, no match, unsupported, not
guessed, stays unknown. Detected from assertion content, not from test names
alone.

The ratio matters. Cartograph's failure mode is not "the feature does not
work", it is "the feature claims something it should have refused", and only
negative tests catch that.

### 3. Standing invariants are covered

Tests must exist asserting the invariants that hold across the whole product:

| Invariant | Recognised by |
|---|---|
| Ambiguity produces no accepted edge | `Ambiguous` + no-edge assertion |
| An unknown method never becomes GET | a test naming GET-defaulting |
| Unknown values stay unknown | a test asserting a value is not resolved |
| Accepted edges always carry evidence | an evidence assertion on an edge |

Only invariants relevant to what the repository currently implements are
required; a milestone before the resolver existed is not asked for edge
invariants.

### 4. High-risk milestones show real-repository validation

For M04–M08, M10, M12 and M13, the milestone's checkpoint entry must record
validation against real repositories — named corpora with counts, not a claim
that it was done.

### 5. Verification findings are recorded

The current milestone's entry in `CHECKPOINTS.md` must contain a
**Verification findings** section with substantive content. "None" alone
fails: the section must state what was tested to establish that result.

### 6. No unresolved verification failure

The findings section must not leave a discovered defect open without either a
fix or an explicitly recorded limitation.

## Running it

```bash
make gates          # QG-001 … QG-009
```

## Failure means

Stop. Do not open the pull request. Add the missing verification, or record
honestly what was not verified and why — an acknowledged gap is a finding, a
silent one is a defect.
