# QG-005 — Security & secrets

Scans every git-tracked file (vendored `agentos/` included), whatever its
extension and binary ones too, for:

- Credential patterns: GitHub `ghp_`/`github_pat_`/`gho_` tokens, Groq `gsk_`
  keys (the credential `cartograph-ask` sends), AWS `AKIA…` keys, Slack
  tokens, private key blocks, `.env` files.
- Machine-specific absolute paths (RULE: no machine paths committed):
  `/Users/<name>/` and `/home/<name>/` in any case, `/Volumes/<name>/`,
  `C:\Users\<name>`, and any other folder on any drive, such as
  `D:/<folder>/`. The separator may be either slash, and doubled or escaped as
  in a JSON string.
- `.env`, `*.pem`, `*.key`, `credentials.json` must not be tracked.

Not reported as machine paths: placeholders (`<name>`, `...`, `dev`, `user`,
`username`, `you`, `External`, `example`, `C:/path/to/`, and the made-up roots
in `PLACEHOLDER_PATHS`); folders every machine has (`C:/Windows`,
`C:/Program Files`, `/Users/Shared`); and what only looks like one: a web
address, a relative path (`src/Users/Models/`), a scheme (`x://`) or an escape
in a string or pattern. A home or a mounted volume with nothing after its name,
a file directly on a drive (`D:/notes.txt`), a network share, a first folder or
volume with `'` or `+` in its name, or named like an escape (`D:/x64/`), and a
drive path straight after a comma are not detected.

Every tracked name is scanned as it is on disk, including names git would
otherwise quote (non-ASCII, quotes, tabs, newlines): the list comes from
`git ls-files -z -s`. A symlink is scanned as its link text (its content in
git), not followed. A submodule is not scanned here; its files are its own
repository's. A file deleted in the working tree and not yet staged is noted
and skipped. Any other tracked file the gate cannot read fails the gate rather
than counting as clean.

Also (by review at M00, mechanically later): logging code paths never emit
source contents, env values or tokens (RULE 015).
