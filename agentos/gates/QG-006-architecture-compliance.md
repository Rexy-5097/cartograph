# QG-006 — Architecture compliance

- **Prohibited-for-v1 dependency scan** over all `Cargo.toml` files: neo4j,
  postgres/sqlx/diesel, redis, aws-sdk/s3, kafka, kubernetes, langchain,
  vector-db crates, docker requirements. Manifests are parsed as TOML
  (`tomllib`, Python 3.11 or newer), so a dependency is seen by its real crate
  name whether it is written as a line, a table, a dotted key or under another
  name (`package = "..."`, here or in the workspace root). One that cannot be
  parsed fails the gate.
- **The same scan over all `Cargo.lock` files**, for a prohibited crate that
  another crate brings in. One that Cargo locks but never builds, by its own
  `cargo tree`, is noted and not failed. A manifest whose dependency its
  lockfile does not list fails the gate, since what that dependency brings in
  cannot be seen.
- **petgraph containment**: `petgraph` appears only in `cartograph-graph`'s
  dependencies and never in any `pub` signature (checked by grep over public
  API surface + enforced by outside-in integration tests).
- **Dependency direction**: core depends on no Cartograph crate; nothing
  depends on cli.
- **Frozen-stack conformance**: new dependencies not named in the frozen stack
  need an ADR reference in the PR.
