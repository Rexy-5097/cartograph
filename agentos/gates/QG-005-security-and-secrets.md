# QG-005 — Security & secrets

Scans every git-tracked file (vendored `agentos/` included), whatever its
extension and binary ones too, for:

- Credential patterns: GitHub `ghp_`/`github_pat_`/`gho_` tokens, Groq `gsk_`
  keys (the credential `cartograph-ask` sends), AWS `AKIA…` keys, Slack
  tokens, private key blocks, `.env` files.
- Machine-specific absolute paths (`/Users/...`, `/Volumes/...`, `C:\Users\...`)
  outside documented placeholders (RULE: no machine paths committed).
- `.env`, `*.pem`, `*.key`, `credentials.json` must not be tracked.

Also (by review at M00, mechanically later): logging code paths never emit
source contents, env values or tokens (RULE 015).
