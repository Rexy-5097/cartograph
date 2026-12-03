# cartograph-tui: Cartograph's terminal user interface (demo)

A full-screen terminal interface for Cartograph, for feedback before it goes into the npm package. Not published.

- **Browse:** go to a project folder in the left pane, or with `cd` at the prompt.
- **Ask:** run Cartograph's commands at the prompt and read the answers in the output pane, in plain words.
- **Same engine:** every result is the native engine's own `--json` output, found by the npm launcher's resolver (`npm/lib/resolve.js`). Nothing is analysed in JavaScript, so the interface and the `cartograph` command can never disagree.

## Run it

From this folder:

```bash
npm install
node bin/cartograph-tui.js [folder]
```

It needs a built engine. `cargo build --release -p cartograph-cli` at the repository root is enough; `CARTOGRAPH_BINARY` overrides the location.

The map (`m`) also needs its helper, `scene/` (`cartograph-scene`), which prints a project's map with the layout engine's own positions by calling `cartograph-desktop`. Build it once in `scene/` with `cargo build --release --offline`; `CARTOGRAPH_SCENE` overrides the location.

## Use it

Anything you type goes to the prompt, as in a terminal:

| Type | Does |
|---|---|
| `cd <folder>` (Tab completes), `ls`, `pwd` | move around |
| `a` or `analyze` | map this folder: what it found, connected and could not prove |
| `t <name>` or `trace <name>` | a diagram of where a function leads (boxes and arrows, a pulse running along the links), then each step with its proof |
| `b <name>` or `blast <name>` | everything that depends on something |
| `g` or `gaps` | connections it saw but could not prove, by reason |
| `m` or `map` | the whole project as a map, as on the website: a dot per part, faint lines for the links, the most depended-on parts named, pulses running along the links |
| `m <name>` | the map with one part and everything linked to it lit and named |
| `still` | pause or resume the diagram's motion |
| `help`, `clear`, `q` | help, clear, quit |

| Key | Does |
|---|---|
| Up, Down, Enter, Left | browse folders (after Esc) |
| Up, Down at the prompt | command history |
| Esc | back to the folder pane |
| Tab | switch pane |
| PgUp, PgDn | scroll the output |
| arrows, `+` `-`, `0`, `h` | on the map (Tab to it): move, zoom, fit, show or hide test code |
| Ctrl+C | quit |

Results are cached per folder for the session, so asking again is instant.

## Checks

- `node test/flows.js`: drives the keys and commands on the repository's `blast` fixture and prints each screen.
- `node test/big.js <folder>`: analyzes and runs `blast` on a large project.
- `node test/diagram.js <folder> <name> [width]`: prints a trace diagram.
- `node test/trace-big.js <folder> <name>`: the trace screen on a large project.
- `node test/map.js <folder>`: the map, zoomed in, and `m FFAdminUser` (a Flagsmith name; use one from your project).

## Decisions and open questions

- **Decided:** the package and command are `cartograph-tui`, which was free on npm on 2026-12-03 (`cartograph` and `cartograph-cli` belong to other packages; see `npm/README.md`). A name is reserved only once something is published under it.
- **Open:** whether the interface ships inside the launcher package or as its own package.
- **Open:** the map helper is a second binary only because the `cartograph` command has no way to print positions. Shipping the map means either a `cartograph map --json` command or the helper as part of the engine package.
- **Open:** how prebuilt engines reach users. The launcher looks for `vendor/<target>/cartograph`; per-platform optional packages are the usual route.
