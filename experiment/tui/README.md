# Cartograph terminal interface (demo)

A full-screen terminal interface for Cartograph, for feedback before it goes into the npm package. Not published.

- **Browse:** go to a project folder in the left pane, or with `cd` at the prompt.
- **Ask:** run Cartograph's commands at the prompt and read the answers in the output pane, in plain words.
- **Same engine:** every result is the native engine's own `--json` output, found by the npm launcher's resolver (`npm/lib/resolve.js`). Nothing is analysed in JavaScript, so the interface and the `cartograph` command can never disagree.

## Run it

From this folder:

```bash
npm install
node bin/cartograph-ui.js [folder]
```

It needs a built engine. `cargo build --release -p cartograph-cli` at the repository root is enough; `CARTOGRAPH_BINARY` overrides the location.

## Use it

Anything you type goes to the prompt, as in a terminal:

| Type | Does |
|---|---|
| `cd <folder>` (Tab completes), `ls`, `pwd` | move around |
| `a` or `analyze` | map this folder: what it found, connected and could not prove |
| `t <name>` or `trace <name>` | follow where a function leads, step by step, with the proof |
| `b <name>` or `blast <name>` | everything that depends on something |
| `g` or `gaps` | connections it saw but could not prove, by reason |
| `help`, `clear`, `q` | help, clear, quit |

| Key | Does |
|---|---|
| Up, Down, Enter, Left | browse folders (after Esc) |
| Up, Down at the prompt | command history |
| Esc | back to the folder pane |
| Tab | switch pane |
| PgUp, PgDn | scroll the output |
| Ctrl+C | quit |

Results are cached per folder for the session, so asking again is instant.

## Checks

- `node test/flows.js`: drives the keys and commands on the repository's `blast` fixture and prints each screen.
- `node test/big.js <folder>`: analyzes and runs `blast` on a large project.

## Not yet decided (for review)

- The package and command names. `cartograph-cli` and `cartograph` on npm belong to other packages (see `npm/README.md`).
- Whether the interface ships inside the launcher package or as its own package.
- How prebuilt engines reach users. The launcher looks for `vendor/<target>/cartograph`; per-platform optional packages are the usual route.
