# Site facelift plan: cartograph.co.in

**Status:** in the lab, not live.
- The work is on branch `lab/site-visualizer`, previewed locally at `/lab/` and `/lab/visualizer`.
- The live home page (`docs/index.md` and `Landing.vue`) is untouched until the owner approves a change.
- The lab pages carry `noindex` and are not linked from the site's navigation.

## Who the home page is for

- **Today:** the page speaks to people who already know static analysis. Its hero carries milestone codes ("v0.1.0 · M17 in progress"). Its globe orbits recall figures ("0.907 HttpCall recall · Airflow"). Two whole sections are benchmark tables and figures.
- **Who else arrives:** a first-time visitor, a manager or an investor who will not decode those numbers. They leave without learning the one thing that matters: **Cartograph shows how a codebase fits together, and proves every connection.**
- **The aim:** the home page explains the outcome in plain words and shows it working. The measurements stay on the site, one click away, in Benchmarks, Resolver and Architecture.

## Design read

A preserving redesign of a developer-tool marketing site for a mixed audience.
- **Kept:** the existing language — the near-black and manilla fields, the pink accent, Geist and Geist Mono, the halftone fields, the globe, the motion system with its pause control.
- **Settings:** variance 7, motion 6, density 3, so the pages are calmer and less dense than today.

## What changes

### 1. A visualizer of the product, with a fixed demo

A full-screen walkthrough of what Cartograph does, in five steps.

| Step | What the visitor sees |
|---|---|
| **Your code** | Three real files, a screen in TypeScript and two server files in Python, that never mention each other. |
| **Cartograph reads it** | The four lines that matter light up, each with a plain label: "asks for /api/orders", "answers /api/orders", "reads Order data", "stored in table orders". |
| **It connects the dots** | Lines draw across files and across languages. |
| **A map with proof** | The files fold into a four-step map. Each connection opens Cartograph's own evidence sentence and the line of code it came from. |
| **Ask it questions** | "Where does loadOrders end up?" follows the path to the table. "What depends on the orders table?" walks it backwards. |

**The demo data is real.** It is Cartograph's actual output (`--json`, from the build at `9ee0dea`) for the `blast` fixture in its own test suite. Nothing is mocked.

**Controls:** next and previous, autoplay, the arrow keys and Esc. Under reduced motion, every state appears without animation.

### 2. The globe as the way in

- **The button:** a round button sits at the centre of the hero globe, with the Cartograph mark inside it.
- **The transition:** on click, the mark builds itself and a dark circle opens from the globe's centre to fill the screen; the visualizer settles in.
- **Closing:** Esc, the close button or browser Back.
- **Reduced motion:** the visualizer simply opens.
- **The orbit labels:** they change from benchmark figures to plain promises, such as "Runs on your computer" and "Proof on every link".

### 3. Plain, short content

| Section | Today | In the lab |
|---|---|---|
| Hero | "Compute the architecture / Prove the relationships"; milestone codes | "Map your codebase / Prove every link"; three plain facts |
| Intro | Engine description with technical terms | Two short sentences on the outcome |
| Five surfaces | Command names and ADR links | What each one is for, in a sentence |
| How it works | Parser and resolver detail | Read, Connect, Prove: one sentence each |
| Real output | An Airflow terminal trace and benchmark cards | "One request, start to finish", with a button into the visualizer |
| Measured | Recall, calibration error, 14,932 edges | Removed from the home page (kept in Benchmarks) |
| Principles | Five principles in engineering language | The same five, in plain words |
| Corpus marquee | Benchmark repository names | Removed from the home page (kept in Benchmarks) |

- **Language rules:** the lab's visible copy uses no em-dashes, no milestone codes and no unexplained figures.
- **Depth one click away:** every claim still links to the page that backs it.

### 4. Short, not overwhelming

- **Sections:** the home page drops from nine sections to seven.
- **Paragraphs:** about 25 words at most.
- **Headlines:** about 8 words at most.
- **Buttons:** short labels, one per purpose.

## How it ships

1. **Lab (this branch):** build the work, check it in the browser at desktop and phone widths, under reduced motion and with motion paused, then run `npm run build` and `npm run check-links`.
2. **Owner review of the lab pages.** Copy changes are the owner's call: the README's statements are the source the home page quotes.
3. **Promote:** replace `Landing.vue`'s content with the lab's, keep `/lab/visualizer` as a permanent page, and remove the lab copies.
4. **Later, separately:** apply the same plain-language pass to the start of the Benchmarks and Architecture pages (a short "in plain words" paragraph above the detail), and remove the em-dashes from the site's visible copy.

## Not in scope

- Changing any claim, figure or caveat.
- The analysis engine.
- The desktop app.
- The documentation pages' content.
