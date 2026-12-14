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

Both maps (`m` and `tmap`) also need the helper, `scene/` (`cartograph-scene`), which prints a project's map with the layout engine's own positions by calling `cartograph-desktop`. Build it once in `scene/` with `cargo build --release --offline`; `CARTOGRAPH_SCENE` overrides the location.

## Use it

Anything you type goes to the prompt, as in a terminal:

| Type | Does |
|---|---|
| `cd <folder>` (Tab completes), `ls`, `pwd` | move around |
| `a` or `analyze` | map this folder: what it found, connected and could not prove |
| `t <name>` or `trace <name>` | a diagram of where a function leads (boxes and arrows, a pulse running along the links), then each step with its proof |
| `b <name>` or `blast <name>` | everything that depends on something |
| `g` or `gaps` | connections it saw but could not prove, by reason |
| `m` or `map` | the whole project as a map in your browser, the website's real-project map for the folder you are in, in layers: one floor each for screens, API endpoints, server code and tables, so a request reads top to bottom. Drag to turn, scroll to zoom, click a dot to follow what it uses and what uses it (with Back), find a part, browse by folder, filter by group, show tests, or switch to Flat for the map seen from above. Served from 127.0.0.1 only (`src/mapserver.js`), loading nothing from the internet (the map code and three.js are served from this computer too); the address is shown in the output pane |
| `m <name>` | the browser map opened on one part, its links lit and its neighbours named |
| | Test code is hidden at first, unless hiding it would leave nothing to see (no links, or under a tenth of the parts): then it is shown, and the map says why. Cartograph's own repository is like this: its code is Rust, which the engine does not read, so what it maps there is its test fixtures |
| `tmap [name]` | the same map drawn in the terminal, full screen, in Braille dots, for when there is no browser (over SSH, say) |
| `still` | pause or resume the diagram's motion |
| `help`, `clear`, `q` | help, clear, quit |

| Key | Does |
|---|---|
| Up, Down, Enter, Left | browse folders (after Esc) |
| Up, Down at the prompt | command history |
| Esc | back to the folder pane |
| Tab | switch pane |
| PgUp, PgDn | scroll the output |
| arrows, `+` `-`, `0`, `t` | on the terminal map: move, zoom, fit, show or hide test code |
| `/` then a name, `c` | on the terminal map: find a part and light its links; clear it |
| Esc, then `f` | leave the terminal map for the panes; back to full screen |
| Ctrl+C | quit |

Results are cached per folder for the session, so asking again is instant.

The screen is redrawn line by line, only where something changed, in synchronized updates (`src/screen.js`), so the motion does not blink.

## Checks

- `node test/flows.js`: drives the keys and commands on the repository's `blast` fixture and prints each screen.
- `node test/big.js <folder>`: analyzes and runs `blast` on a large project.
- `node test/diagram.js <folder> <name> [width]`: prints a trace diagram.
- `node test/trace-big.js <folder> <name>`: the trace screen on a large project.
- `node test/map-browser.js <folder> [name]`: `m` serves the map; checks the page, the data, that other paths are refused, and an unknown name. Opens no browser (`CARTOGRAPH_NO_BROWSER`).
- `node test/mapserver.js <folder>`: serves a project's map on 127.0.0.1 to look at, until Ctrl+C.
- `node test/map.js <folder> [name]`: the terminal map (`tmap`) and its keys (the name defaults to Flagsmith's `FFAdminUser`).
- `node test/map-draw.js <folder> [cols] [rows] [name]`: the map as drawn at a given terminal size.
- `node test/screen.js`: the screen writer sends only changed lines and never erases (no blinking).
- `node test/files.js`: the folder scan skips folders exactly as discovery does, one case per clause of the rule: a folder named `build`, `dist`, `coverage` or `target` is read when `__init__.py`, or TypeScript source without a compiled twin, sits in it and no pip `*.dist-info` folder does. It reads the name lists from `discovery.rs` and checks that the scan's own lists hold the same names, both ways.
- `node test/summary.js`: the summary's "not read:" row: the paths first, so a name shows at 80 columns, five named and the rest counted, and the rule word for word as `discovery.rs` states it.

## Decisions and open questions

- **Decided:** the package and command are `cartograph-tui`, which was free on npm on 2026-12-03 (`cartograph` and `cartograph-cli` belong to other packages; see `npm/README.md`). A name is reserved only once something is published under it.
- **Open:** whether the interface ships inside the launcher package or as its own package.
- **Shared:** the browser map and the website's real-project map are one module, `docs/.vitepress/theme/map3d/map3d.js`; `src/map.html` is a thin page around it, and the local server serves it (and three.js from `node_modules`) on exact routes.
- **Open:** the map helper is a second binary only because the `cartograph` command has no way to print positions. Shipping the map means either a `cartograph map --json` command or the helper as part of the engine package.
- **Open:** how prebuilt engines reach users. The launcher looks for `vendor/<target>/cartograph`; per-platform optional packages are the usual route.
