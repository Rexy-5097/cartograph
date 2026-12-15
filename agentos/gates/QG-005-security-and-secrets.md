# QG-005 — Security & secrets

Scans every git-tracked file (vendored `agentos/` included), whatever its
extension and binary ones too, for:

- Credential patterns: GitHub `ghp_`/`github_pat_`/`gho_` tokens, Groq `gsk_`
  keys (the credential `cartograph-ask` sends), AWS `AKIA…` keys, Slack
  tokens, private key blocks, `.env` files.
- Machine-specific absolute paths (`/Users/...`, `/Volumes/...`, `C:\Users\...`)
  outside documented placeholders (RULE: no machine paths committed).
- `.env`, `*.pem`, `*.key`, `credentials.json` must not be tracked.

Every tracked name is scanned as it is on disk, including names git would
otherwise quote (non-ASCII, quotes, tabs, newlines): the list comes from
`git ls-files -z -s`. A symlink is scanned as its link text (its content in
git), not followed. A submodule is not scanned here; its files are its own
repository's. A file deleted in the working tree and not yet staged is noted
and skipped. Any other tracked file the gate cannot read fails the gate rather
than counting as clean.

Also (by review at M00, mechanically later): logging code paths never emit
source contents, env values or tokens (RULE 015).
