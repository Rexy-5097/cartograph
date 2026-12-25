# QG-007 — Documentation & change tracking

- `CHANGELOG.md`, `CHECKPOINTS.md` and `context/state.md` name the active
  milestone, read from `current_milestone` in `artifacts/project-state.yaml`. A
  range such as "M00 – M17" does not count. A milestone whose status is
  `NOT_STARTED` has changed nothing, so only the state file has to name it.
  This is the part `run_gates.py` checks; the rest is for the reviewer.
- CHANGELOG has an entry for the change.
- CHECKPOINTS.md and `artifacts/project-state.yaml` reflect reality — the state
  file may not claim PASS for a gate that did not run (Part 16 rule).
- Docs describe implemented behavior only; future behavior is explicitly
  labelled with its milestone.
- New/changed architecture has its ADR, indexed in `context/decisions.md`.
