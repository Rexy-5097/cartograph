"use strict";

const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const fixtures = "crates/cartograph-parser/tests/fixtures";
const ts = fixtures + "/invalid-utf8.ts";
const py = fixtures + "/python/invalid_utf8.py";

function review(t) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "cartograph-review-"));
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }));
  const base = path.join(cwd, "trees/base");
  const head = path.join(cwd, "trees/head");
  for (const tree of [base, head]) {
    fs.mkdirSync(path.join(tree, fixtures, "python"), { recursive: true });
    for (const file of [ts, py]) {
      fs.copyFileSync(path.resolve(__dirname, "../..", file), path.join(tree, file));
    }
  }
  const run = () => execFileSync(process.execPath, [path.join(__dirname, "prepare-review.js")], { cwd });
  return { base, head, run };
}

test("only the two intentional parse failures are omitted on both sides", (t) => {
  const { base, head, run } = review(t);
  const other = path.join(head, "invalid-utf8.ts");
  fs.copyFileSync(path.join(head, ts), other);
  run();
  for (const tree of [base, head]) {
    for (const file of [ts, py]) assert.ok(!fs.existsSync(path.join(tree, file)));
  }
  assert.ok(fs.existsSync(other));
});

test("changed contents, missing files and symlinked parents are left alone", (t) => {
  const { base, head, run } = review(t);
  const changed = fs.readFileSync(path.join(head, ts));
  changed[0] ^= 1;
  fs.writeFileSync(path.join(head, ts), changed);
  fs.unlinkSync(path.join(base, ts));
  const outside = path.resolve(head, "../../outside");
  fs.renameSync(path.dirname(path.join(head, py)), outside);
  fs.symlinkSync(outside, path.dirname(path.join(head, py)), "junction");
  run();
  assert.deepEqual(fs.readFileSync(path.join(head, ts)), changed);
  assert.ok(fs.existsSync(path.join(outside, "invalid_utf8.py")));
  assert.ok(!fs.existsSync(path.join(base, py)));
});
