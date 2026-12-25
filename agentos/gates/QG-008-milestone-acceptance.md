# QG-008 — Frozen M04-M07 deliverables

A regression check on accepted milestones. It is frozen: it does not read
`current_milestone`, and a PASS says nothing about the active milestone.

- The files M04 to M07 delivered still exist: the resolver's sources, tests and
  documents, and the M07 benchmark with its results. So do the definitions of
  M00 to M04.
- The boundaries they set still hold: the resolver's sources hold no capability
  of M08 or later and never read the environment, an edge is built only from an
  accepted match, no dependency of an unbuilt milestone has been added, and the
  CLI has no `analyze` command.

The active milestone is checked by [QG-007](QG-007-documentation.md) and
[QG-009](QG-009-continuous-verification.md). Its acceptance criteria (its file
in [`../milestones/`](../milestones/)) are for the reviewer and the owner:
human acceptance of the pull request, not a gate, creates the checkpoint tag.
