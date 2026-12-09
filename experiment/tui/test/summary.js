// DEMO check: the summary names the folders discovery did not read. node test/summary.js
//
// The "not read:" row leads with the paths, so a name shows at 80 columns,
// names five and counts the rest, and states discovery.rs's rule word for word.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { SKIP_RULE, summary } from "../src/render.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const discovery = fs.readFileSync(path.join(here, "../../../crates/cartograph-pipeline/src/discovery.rs"), "utf8");
const literal = discovery.match(/pub const SKIP_RULE: &str = "([\s\S]*?)";/);
// A Rust string continues past a backslash at a line's end, dropping the leading spaces.
const RUST_RULE = literal ? literal[1].replace(/\\\r?\n\s*/g, "") : null;

/** The output pane's text width at 80 columns: app.js gives the file list 26, a gap 1, and the border and padding 4. */
const WIDTH_AT_80 = 80 - 26 - 1 - 4;

const lines = (skipped, sm = {}) =>
  summary({ repository: { name: "shop", skipped_directories: skipped }, languages: { python: 3 }, summary: { files: 3, ...sm } }, 1000).map((line) =>
    line.map((segment) => segment.t).join(""),
  );
const row = (skipped) => lines(skipped).find((line) => line.startsWith("not read:"));
const dirs = (count) => Array.from({ length: count }, (_, i) => `a${i + 1}/dist`);

const checks = [
  ["the rule is discovery.rs's, word for word", () => RUST_RULE !== null && SKIP_RULE === RUST_RULE],
  ["nothing skipped, no row", () => row([]) === undefined],
  ["one folder, singular", () => row(["web/dist"]) === `not read: web/dist (1 folder named build, dist, coverage or target; ${SKIP_RULE})`],
  ["five folders, all named", () => row(dirs(5)) === `not read: a1/dist, a2/dist, a3/dist, a4/dist, a5/dist (5 folders named build, dist, coverage or target; ${SKIP_RULE})`],
  ["seven folders, five named and two counted", () => row(dirs(7)) === `not read: a1/dist, a2/dist, a3/dist, a4/dist, a5/dist, and 2 more (7 folders named build, dist, coverage or target; ${SKIP_RULE})`],
  ["a name shows at 80 columns", () => row(["src/sentry/static/sentry/dist", "web/build"]).slice(0, WIDTH_AT_80).includes("src/sentry/static/sentry/dist")],
  ["unreadable parts, every analysed file read", () => lines([], { diagnostics: 4, files_failed: 0 }).some((line) => line.endsWith("4 small parts of files could not be read; every analysed file was read"))],
  ["unreadable files are counted instead", () => lines([], { diagnostics: 4, files_failed: 2 }).some((line) => line.endsWith("4 small parts of files could not be read, and 2 files not at all"))],
];

let failed = 0;
for (const [label, check] of checks) {
  if (!check()) {
    failed++;
    console.log(`FAIL: ${label}`);
  }
}
console.log(failed === 0 ? `PASS: ${checks.length} checks` : `FAIL: ${failed} of ${checks.length} checks`);
if (failed > 0) process.exitCode = 1;
