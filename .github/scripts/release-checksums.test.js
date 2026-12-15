#!/usr/bin/env node
"use strict";

// Tests for the release checksum list, SHA256SUMS (#213).
//
// A release cannot be cut here, so the publish job's input is simulated: the
// directory layout `actions/download-artifact@v4` writes (one directory per
// artifact), the same script the workflow runs over it, and then what a user
// does — download assets from the release page, which serves them flat under
// their bare names, and run `sha256sum -c`. The workflow's wiring is checked
// as text, as for the merge-base lookup. Needs `bash` and GNU `sha256sum`,
// which every Linux runner has.

const assert = require("assert");
const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const SCRIPT = path.join(__dirname, "release-checksums.sh");

// The archives the build matrix in release.yml produces, one per target.
const ASSETS = [
  "cartograph-aarch64-apple-darwin.tar.gz",
  "cartograph-x86_64-apple-darwin.tar.gz",
  "cartograph-x86_64-pc-windows-msvc.zip",
  "cartograph-x86_64-unknown-linux-gnu.tar.gz",
];

let failures = 0;
function test(name, fn) {
  try {
    fn();
    console.log(`ok   ${name}`);
  } catch (error) {
    failures += 1;
    console.error(`FAIL ${name}\n     ${error.message}`);
  }
}

const scratchDirs = [];
function scratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "release-sums-"));
  scratchDirs.push(dir);
  return dir;
}

/// The layout download-artifact@v4 writes without `merge-multiple`: each
/// archive inside a directory named after its artifact, `cartograph-<target>`.
function downloadedArtefacts(root, assets = ASSETS) {
  const dir = path.join(root, "artefacts");
  for (const asset of assets) {
    const artifact = asset.replace(/\.(tar\.gz|zip)$/, "");
    fs.mkdirSync(path.join(dir, artifact), { recursive: true });
    fs.writeFileSync(path.join(dir, artifact, asset), `archive bytes for ${asset}\n`);
  }
  return dir;
}

function generate(dir) {
  return spawnSync("bash", [SCRIPT, dir], { encoding: "utf8" });
}

/// What a user ends up with: the chosen assets and SHA256SUMS from the release
/// page, side by side in one directory.
function userDownload(root, artefacts, assets) {
  const dir = path.join(root, "download");
  fs.mkdirSync(dir);
  for (const asset of assets) {
    const artifact = asset.replace(/\.(tar\.gz|zip)$/, "");
    fs.copyFileSync(path.join(artefacts, artifact, asset), path.join(dir, asset));
  }
  fs.copyFileSync(path.join(artefacts, "SHA256SUMS"), path.join(dir, "SHA256SUMS"));
  return dir;
}

function sha256sumCheck(dir, ...flags) {
  return spawnSync("sha256sum", ["-c", ...flags, "SHA256SUMS"], { cwd: dir, encoding: "utf8" });
}

/// SHA256SUMS as [hash, name] pairs. GNU writes `<hash>  <name>`, or
/// `<hash> *<name>` where it marks binary mode (Windows).
function entries(file) {
  return fs
    .readFileSync(file, "utf8")
    .split("\n")
    .filter((line) => line)
    .map((line) => {
      const m = /^([0-9a-f]{64}) [ *](.+)$/.exec(line);
      assert.ok(m, `not a sha256sum line: ${line}`);
      return [m[1], m[2]];
    });
}

/// The publish job's steps, each `- ` entry under its `steps:` with its text.
function publishSteps() {
  const file = path.join(__dirname, "..", "workflows", "release.yml");
  const text = fs.readFileSync(file, "utf8");
  const job = text.slice(text.indexOf("\n  publish:\n"));
  assert.ok(job.length > 1, "release.yml has no publish job");
  const steps = [];
  for (const line of job.split("\n")) {
    if (/^ {6}- /.test(line)) {
      steps.push(line);
    } else if (steps.length > 0) {
      steps[steps.length - 1] += `\n${line}`;
    }
  }
  return steps;
}

function stepIndex(steps, needle) {
  const index = steps.findIndex((s) => s.includes(needle));
  assert.notStrictEqual(index, -1, `no publish step containing "${needle}"`);
  return index;
}

// ── What a user downloads verifies (#213) ──────────────────────────────

test("every line names the asset as the release page serves it, bare", () => {
  const root = scratch();
  const artefacts = downloadedArtefacts(root);
  const r = generate(artefacts);
  assert.strictEqual(r.status, 0, r.stderr);
  const listed = entries(path.join(artefacts, "SHA256SUMS"));
  assert.deepStrictEqual(listed.map(([, name]) => name), ASSETS);
  for (const [hash, name] of listed) {
    const artifact = name.replace(/\.(tar\.gz|zip)$/, "");
    const bytes = fs.readFileSync(path.join(artefacts, artifact, name));
    assert.strictEqual(hash, crypto.createHash("sha256").update(bytes).digest("hex"), name);
  }
});

test("one downloaded archive verifies with --ignore-missing", () => {
  const root = scratch();
  const artefacts = downloadedArtefacts(root);
  assert.strictEqual(generate(artefacts).status, 0);
  const dir = userDownload(root, artefacts, ["cartograph-x86_64-unknown-linux-gnu.tar.gz"]);
  const r = sha256sumCheck(dir, "--ignore-missing");
  assert.strictEqual(r.status, 0, r.stdout + r.stderr);
  assert.strictEqual(r.stdout.trim(), "cartograph-x86_64-unknown-linux-gnu.tar.gz: OK");
});

test("every downloaded archive verifies with a plain sha256sum -c", () => {
  const root = scratch();
  const artefacts = downloadedArtefacts(root);
  assert.strictEqual(generate(artefacts).status, 0);
  const r = sha256sumCheck(userDownload(root, artefacts, ASSETS), "--strict");
  assert.strictEqual(r.status, 0, r.stdout + r.stderr);
  assert.deepStrictEqual(
    r.stdout.trim().split("\n"),
    ASSETS.map((a) => `${a}: OK`),
  );
});

test("a download that does not match its checksum still fails", () => {
  const root = scratch();
  const artefacts = downloadedArtefacts(root);
  assert.strictEqual(generate(artefacts).status, 0);
  const dir = userDownload(root, artefacts, ["cartograph-x86_64-pc-windows-msvc.zip"]);
  fs.appendFileSync(path.join(dir, "cartograph-x86_64-pc-windows-msvc.zip"), "tampered");
  const r = sha256sumCheck(dir, "--ignore-missing");
  assert.notStrictEqual(r.status, 0, r.stdout);
  assert.ok(r.stdout.includes("cartograph-x86_64-pc-windows-msvc.zip: FAILED"), r.stdout);
});

test("archives already side by side (merge-multiple) give the same list", () => {
  const nestedRoot = scratch();
  const nested = downloadedArtefacts(nestedRoot);
  assert.strictEqual(generate(nested).status, 0);
  const flat = path.join(scratch(), "artefacts");
  fs.mkdirSync(flat);
  for (const asset of ASSETS) {
    fs.writeFileSync(path.join(flat, asset), `archive bytes for ${asset}\n`);
  }
  assert.strictEqual(generate(flat).status, 0);
  assert.strictEqual(
    fs.readFileSync(path.join(flat, "SHA256SUMS"), "utf8"),
    fs.readFileSync(path.join(nested, "SHA256SUMS"), "utf8"),
  );
});

// ── What the script refuses ────────────────────────────────────────────

test("no archives at all is a failure, not an empty list", () => {
  const dir = path.join(scratch(), "artefacts");
  fs.mkdirSync(dir);
  const r = generate(dir);
  assert.notStrictEqual(r.status, 0);
  assert.ok(r.stderr.includes("no .tar.gz or .zip archives"), r.stderr);
});

test("two archives with one name are refused: the release page holds one", () => {
  const root = scratch();
  const dir = path.join(root, "artefacts");
  for (const artifact of ["first", "second"]) {
    fs.mkdirSync(path.join(dir, artifact), { recursive: true });
    fs.writeFileSync(path.join(dir, artifact, "cartograph-x.tar.gz"), artifact);
  }
  const r = generate(dir);
  assert.notStrictEqual(r.status, 0);
  assert.ok(r.stderr.includes("cartograph-x.tar.gz"), r.stderr);
});

// ── The workflow runs this script, in the right place ──────────────────

test("the publish job checks out the script, then downloads, sums and attaches", () => {
  const steps = publishSteps();
  const checkout = stepIndex(steps, "actions/checkout@");
  const download = stepIndex(steps, "actions/download-artifact@");
  const sums = stepIndex(steps, "bash .github/scripts/release-checksums.sh artefacts");
  const attach = stepIndex(steps, "softprops/action-gh-release@");
  // checkout empties the workspace, so it must come before the download.
  assert.ok(checkout < download, "checkout must precede the artifact download");
  assert.ok(steps[checkout].includes("persist-credentials: false"),
    "the publish job's checkout must not keep the token");
  assert.ok(download < sums && sums < attach, "sums must be written between download and attach");
  assert.ok(steps[attach].includes("artefacts/SHA256SUMS"), "SHA256SUMS is not attached");
  // The command that wrote ./cartograph-<target>/... paths is gone.
  assert.ok(!steps.join("\n").includes("-exec sha256sum"), "the old checksum command is still there");
});

for (const dir of scratchDirs) {
  fs.rmSync(dir, { recursive: true, force: true });
}

if (failures > 0) {
  console.error(`\n${failures} test(s) failed`);
  process.exit(1);
}
console.log("\nall release-checksum tests passed");
