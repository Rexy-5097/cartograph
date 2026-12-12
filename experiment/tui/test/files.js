// DEMO check: the folder scan skips folders exactly as discovery.rs does. node test/files.js
//
// One small tree per clause of the rule, so a change to any one clause, here
// or in discovery.rs, fails its own case instead of being hidden in a total.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { detect, OUTPUT, SKIP } from "../src/files.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const discovery = fs.readFileSync(path.join(here, "../../../crates/cartograph-pipeline/src/discovery.rs"), "utf8");
/** A `const NAME: [&str; N] = [...]` list from discovery.rs, comments dropped. */
function rustList(name) {
  const match = discovery.match(new RegExp(String.raw`const ${name}: \[&str; \d+\] = \[([\s\S]*?)\];`));
  if (!match) throw new Error(`${name} not found in discovery.rs`);
  return [...match[1].replace(/\/\/.*$/gm, "").matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}
const ALWAYS_SKIPPED = rustList("ALWAYS_SKIPPED");
const OUTPUT_NAMES = rustList("OUTPUT_NAMES");

const cases = [
  // Python: a package is read, loose files are output.
  ["__init__.py makes a build folder a package", ["backend/build/__init__.py", "backend/build/models.py"], 0, 2],
  ["__init__.py is matched exactly", ["backend/build/__INIT__.py", "backend/build/models.py"], 0, 0],
  ["an .egg-info folder does not make output", ["tools/build/__init__.py", "tools/build/x.egg-info/PKG-INFO"], 0, 1],
  // pip install -t: a *.dist-info folder makes output, __init__.py or not.
  ["a .dist-info folder makes output", ["lambda/build/__init__.py", "lambda/build/app.py", "lambda/build/fastapi-0.110.0.dist-info/METADATA"], 0, 0],
  ["a .dist-info folder is matched in any ASCII case", ["lambda/dist/__init__.py", "lambda/dist/Requests-2.32.3.DIST-INFO/METADATA"], 0, 0],
  ["a file named .dist-info is not the record", ["web/dist/__init__.py", "web/dist/notes.dist-info"], 0, 1],
  ["a folder named only .dist-info is not a record", ["web/dist/__init__.py", "web/dist/.dist-info/METADATA"], 0, 1],
  // TypeScript: a file with no compiled twin beside it is source.
  ["TypeScript with no twin is source", ["web/dist/main.ts"], 1, 0],
  ["a .tsx file with no twin is source, counted as TypeScript", ["web/dist/App.tsx"], 1, 0],
  ["one file with no twin makes the folder source", ["app/target/index.ts", "app/target/index.js", "app/target/extra.ts"], 2, 0],
  ["a .js twin makes output", ["web/dist/index.ts", "web/dist/index.js"], 0, 0],
  ["a .mjs twin makes output", ["web/dist/index.mts", "web/dist/index.mjs"], 0, 0],
  ["a .cjs twin makes output", ["web/dist/index.cts", "web/dist/index.cjs"], 0, 0],
  ["a .jsx twin makes output", ["web/dist/App.tsx", "web/dist/App.jsx"], 0, 0],
  ["a twin's name is compared in any ASCII case", ["web/dist/App.ts", "web/dist/app.js"], 0, 0],
  ["a twin's extension is compared in any ASCII case", ["web/dist/app.TS", "web/dist/app.JS"], 0, 0],
  ["a source extension is read in any ASCII case", ["web/coverage/Report.MTS"], 1, 0],
  // U+212A KELVIN SIGN lower-cases to "k" in JavaScript, but Rust compares ASCII only.
  ["only ASCII letters are folded", ["web/dist/Kelvin.ts", "web/dist/kelvin.js"], 1, 0],
  ["a .py file is no twin", ["web/dist/index.ts", "web/dist/index.py"], 1, 1],
  // Declarations are types of code that lives elsewhere: never source.
  ["a .d.ts declaration is not source", ["lib/coverage/index.d.ts"], 0, 0],
  ["a .d.mts declaration is not source", ["lib/coverage/index.d.mts"], 0, 0],
  ["a .d.cts declaration is not source", ["lib/coverage/index.d.cts"], 0, 0],
  ["a .d.<ext>.ts declaration is not source", ["lib/coverage/styles.d.css.ts"], 0, 0],
  ["a declaration is matched in any ASCII case", ["lib/coverage/INDEX.D.TS"], 0, 0],
  ["a .d..ts file is not a declaration", ["lib/coverage/odd.d..ts"], 1, 0],
  [".pyi alone does not make a package", ["typed/dist/api.pyi"], 0, 0],
  ["__init__.pyi alone does not make a package", ["pkg/build/__init__.pyi"], 0, 0],
  // Only the folder itself is examined.
  ["source one level down does not count", ["web/dist/src/main.ts"], 0, 0],
  // Not every name is output.
  ["a folder with another name is read", ["app/out/handler.py"], 0, 1],
  ["output names are matched exactly, so Build is read", ["app/Build/handler.py"], 0, 1],
  // Each output name, from discovery.rs.
  ...OUTPUT_NAMES.map((name) => [`"${name}" is an output name`, [`app/${name}/handler.py`], 0, 0]),
  // Each always-skipped name, from discovery.rs, even holding a package.
  ...ALWAYS_SKIPPED.map((name) => [`"${name}" is always skipped`, [`app/${name}/__init__.py`, `app/${name}/main.ts`], 0, 0]),
  ["a hidden folder is always skipped", ["app/.cache/__init__.py", "app/.cache/main.ts"], 0, 0],
  ["a CDK cloud assembly is always skipped", ["cdk.out/asset.3f2a1b/__init__.py", "cdk.out/asset.3f2a1b/main.py"], 0, 0],
];

// The two name sets, compared both ways: a name discovery.rs drops while the
// scan still skips it would otherwise leave no case to fail.
const sets = [
  ["the always-skipped names are discovery.rs's", SKIP, ALWAYS_SKIPPED],
  ["the output names are discovery.rs's", OUTPUT, OUTPUT_NAMES],
];

let failed = 0;
for (const [label, tui, rust] of sets) {
  const missing = rust.filter((name) => !tui.has(name));
  const extra = [...tui].filter((name) => !rust.includes(name));
  if (missing.length > 0 || extra.length > 0) {
    failed++;
    console.log(`FAIL: ${label}: missing ${JSON.stringify(missing)}, extra ${JSON.stringify(extra)}`);
  }
}
for (const [label, files, typescript, python] of cases) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "cartograph-tui-files-"));
  for (const f of files) {
    fs.mkdirSync(path.dirname(path.join(root, f)), { recursive: true });
    fs.writeFileSync(path.join(root, f), "");
  }
  const counts = detect(root);
  fs.rmSync(root, { recursive: true, force: true });
  const expected = { typescript, python, capped: false };
  if (JSON.stringify(counts) !== JSON.stringify(expected)) {
    failed++;
    console.log(`FAIL: ${label}: ${JSON.stringify(counts)}, expected ${JSON.stringify(expected)}`);
  }
}
const total = sets.length + cases.length;
console.log(failed === 0 ? `PASS: ${total} checks` : `FAIL: ${failed} of ${total} checks`);
if (failed > 0) process.exitCode = 1;
