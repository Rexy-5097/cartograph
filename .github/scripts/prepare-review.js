"use strict";

// These two parser inputs deliberately fail UTF-8 decoding. Omit just their
// known bytes from the disposable review trees. A change at either path must
// reach the analyser, as must every other file, including other test files.
const fs = require("node:fs");
const path = require("node:path");

function omitFixture(file, bytes) {
  // The head is an untrusted archive. Never follow a symlink in it, even
  // when a parent of the fixture is the link.
  let dir = ".";
  for (const part of path.dirname(file).split(path.sep)) {
    dir = path.join(dir, part);
    if (!fs.lstatSync(dir, { throwIfNoEntry: false })?.isDirectory()) return;
  }
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat?.isFile() || stat.size !== bytes.length) return;
  if (fs.readFileSync(file).equals(bytes)) {
    fs.unlinkSync(file);
    console.log("Omitted intentional invalid UTF-8 fixture: " + file);
  }
}

for (const tree of ["trees/base", "trees/head"]) {
  const fixtures = path.join(tree, "crates/cartograph-parser/tests/fixtures");
  omitFixture(
    path.join(fixtures, "invalid-utf8.ts"),
    Buffer.from('const ok = "start";\nconst bad = "\xff\xfe invalid";\n', "latin1"),
  );
  omitFixture(
    path.join(fixtures, "python/invalid_utf8.py"),
    Buffer.from('ok = "start"\nbad = "\xff\xfe invalid"\n', "latin1"),
  );
}
