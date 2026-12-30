# Security documentation

Policy: [SECURITY.md](../../SECURITY.md). Decision record:
[ADR-0005](../adr/ADR-0005-local-first-privacy.md). Rules 011–015 in
[PROJECT_RULES.md](../../PROJECT_RULES.md).

## Enforcement map

| Invariant | Mechanism today |
|---|---|
| No machine paths as graph locations | `SourceLocation` rejects absolute paths and `..` at construction |
| Env var values never stored | `NodeKind::EnvVar` has no value field |
| No secrets in logs | `cartograph_pipeline::redaction` rewrites every logged value; the command line installs it. The MCP server and the desktop application do not turn logging on |
| Network only for an AI explanation | `ureq` is a dependency of `cartograph-ask` alone; `crates/cartograph-cli/tests/no_network.rs` fails if the command line or the MCP server can reach it |
| AI off by default, per repository | `cartograph-desktop/src/optin.rs`; asked before the key is read (`ask.rs`, `explain`) |
| AI key in the OS keychain only | `cartograph-desktop/src/keychain.rs`; the value is a `cartograph_core::Secret`, which has no `Display` and no `Serialize` |
| Evidence sent to a model holds no machine path or credential | `cartograph_graph::bundle` refuses the whole bundle |
| MCP answers about the authorised repository only | `cartograph_pipeline::authorization`, before anything is read |
| Minimum GitHub scopes | `permissions` in `.github/workflows/architecture-review.yml` |
| No secrets/machine paths committed | QG-005 scans every tracked file on every PR |
| No credential files tracked | `.gitignore` + QG-005 |

Temporary files: no shipped code makes any, so there is nothing to clean. There is
no GitHub App; the review of pull requests is a workflow.
