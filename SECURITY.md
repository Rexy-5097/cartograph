# Security

Cartograph is pointed at private source code. The properties below are
architectural invariants from v1, not features to be added later — they are what
makes it safe to run against an employer's monorepo.

## Invariants

| | |
|---|---|
| **No source leaves the machine** | Default and unconditional. There is no cloud component and no telemetry that carries code. |
| **AI is opt-in** | Per repository, off by default. Cartograph is fully useful with no API key and no network. |
| **Credentials live in the OS keychain** | Never in configuration files, never in the repository. |
| **Logs never carry secrets** | No source contents, tokens, credentials or environment variable values. Redaction happens at the tracing layer. |
| **Telemetry is opt-in** | Off by default. |
| **Minimum GitHub scopes** | The least it can function with. There is no GitHub App; the pull-request review (M14) is a workflow with `contents: read` and `pull-requests: write`, and nothing else. |
| **MCP is session-scoped** | The MCP server (M15) exposes only the repository authorised in the current session. |
| **Temporary files are cleaned on exit** | |

These correspond to RULES 011–015 in [PROJECT_RULES.md](PROJECT_RULES.md) and
are recorded in [ADR-0005](docs/adr/ADR-0005-local-first-privacy.md).

## How the invariants are enforced today

Not by convention. Where possible, by construction:

- `SourceLocation` **rejects absolute paths and `..` traversal** at
  construction, so a local filesystem layout cannot enter the graph as the
  location of anything.
- `NodeKind::EnvVar` records an environment variable **name only**. There is no
  field for a value.
- The command line writes logs to stderr and structured output to stdout. Every
  logged value passes a formatter that replaces home-directory and drive paths
  and credential-shaped values. It knows a fixed list of shapes, so it is a
  second line of defence and not a general secret scanner. The MCP server and
  the desktop application do not turn logging on.
- The AI key is held in a type that cannot be displayed or serialised, and whose
  debug form is a placeholder.
- The command line and the MCP server write no files, temporary ones included.
  Cartograph's code in the desktop application writes one, the AI settings
  described below.
- There is no telemetry code.
- Quality gate [QG-005](agentos/gates/QG-005-security-and-secrets.md) scans
  tracked files for credential patterns and machine-specific paths on every
  pull request.

## What uses the network today

| Part | Network |
|---|---|
| `cartograph` (command line) | None. It has no HTTP client among its dependencies, which a test checks, and no command that listens. |
| `cartograph-mcp` | None of its own: it speaks over stdin and stdout, and the same test covers it. Its answers go to the assistant you connected, which may send them to its own provider. |
| Desktop application | One kind of request, to one address, when you ask for an AI explanation in a repository where you switched AI on. |

Two experiments under `experiment/`, which no release build contains, open a web
server on `127.0.0.1` only: `browser-explorer` and `tui`. Both refuse a request
whose `Host` is not their own address. `browser-explorer` can show lines of
source, from files the analysis cites, and needs a token, new at each start, for
all its data. `tui` has no token, so another program on the same computer can read
the names and file paths of its map while it runs.

### The AI request

The HTTP client is in one crate, `cartograph-ask`, and of the parts above only the
desktop application depends on it
([ADR-0021](docs/adr/ADR-0021-ask-boundary-and-citation-contract.md)). A request
is made only when the selection belongs to the current analysis, AI is switched on
for the repository, and a key for it is in the OS keychain. Otherwise nothing is
sent. With AI off, or without a key, the evidence is shown on its own.

It goes to `https://api.groq.com`. Plain HTTP is refused, no redirect is followed,
and a proxy set in your environment is used.

- **Sent:** your question as you typed it, and the relationships that can be
  followed from the part you selected. For each, that is the kind, name and
  repository-relative file of both ends, the file and line it was seen at, how it
  was found and with what confidence, and Cartograph's own sentence about it, which
  can hold a route, a table name or a call such as `Order(...)`.
- **Not sent:** source files, and where the repository is on your computer. If one
  of those sentences holds a home-directory or drive path, or a credential-shaped
  value, nothing is sent.

The answer is shown only if every quotation in it matches the evidence that was
sent. It cannot change the map.

The key is read from the keychain for each request, under the service
`cartograph-ask`. The application has no screen for storing one yet.

Every folder you analyse in the desktop application is recorded in
`Cartograph/ask-optin.json` in your user configuration folder, whether or not you
use AI: the folder's full path, an identifier made on this computer, and whether AI
is on, which it is not until you switch it on. The file never holds a key.

### The MCP server

The command line that starts the server fixes which repository it answers about
([ADR-0020](docs/adr/ADR-0020-mcp-boundary-and-authorization.md)). No request can
add or change one, and a request for any other folder is refused before anything is
read. Answers hold repository-relative paths only. When two folders are given, the
assistant is told their folder names, or `tree-1` and `tree-2` when those are the
same.

## Reporting a vulnerability

Do not open a public issue.

Report privately through
[GitHub Security Advisories](https://github.com/Rexy-5097/cartograph/security/advisories/new).

Include: affected version or commit, reproduction steps, and impact. Expect an
acknowledgement within seven days. This is a pre-release solo project; response
times reflect that and will be stated honestly rather than promised optimistically.

## Supported versions

Version 0.1.0 is an early release ([changelog](CHANGELOG.md),
[release notes](docs/releases/v0.1.0.md)). No version receives security support
yet.

## Scope

In scope: the Cartograph binary, the core library, the desktop application, the
MCP server, the GitHub Action, and the release supply chain.

Out of scope: the vendored AgentOS framework under `agentos/`, which is
development tooling that ships no runtime code — report those upstream at
[`Rexy-5097/raptors-way`](https://github.com/Rexy-5097/raptors-way).
