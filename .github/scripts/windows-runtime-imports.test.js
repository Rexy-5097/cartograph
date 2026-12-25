#!/usr/bin/env node
"use strict";

// Tests for the check that a Windows release needs no Visual C++ runtime.
//
// The binaries are small PE files laid out here, so this runs on any platform.
// The workflow's wiring is checked as text, as for the release checksums.

const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const { importedDlls, redistributable } = require("./windows-runtime-imports.js");

const SCRIPT = path.join(__dirname, "windows-runtime-imports.js");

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

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "runtime-imports-"));

/// A PE file with one section, loaded at 0x1000 and stored at 0x400, holding
/// the two import tables and their names.
function pe({ imports = [], delayed = [], plus = true } = {}) {
  const bytes = Buffer.alloc(0x2000);
  const RVA = 0x1000;
  const RAW = 0x400;
  bytes.write("MZ", 0, "latin1");
  bytes.writeUInt32LE(0x80, 0x3c);
  bytes.write("PE\0\0", 0x80, "latin1");
  bytes.writeUInt16LE(1, 0x86);
  const directories = plus ? 112 : 96;
  bytes.writeUInt16LE(directories + 128, 0x94);
  const optional = 0x98;
  bytes.writeUInt16LE(plus ? 0x20b : 0x10b, optional);
  bytes.writeUInt32LE(16, optional + directories - 4);
  const section = optional + directories + 128;
  bytes.writeUInt32LE(RVA, section + 12);
  bytes.writeUInt32LE(0x1000, section + 16);
  bytes.writeUInt32LE(RAW, section + 20);

  let text = 0x800;
  const table = (directory, at, size, field, names) => {
    if (names.length === 0) return;
    bytes.writeUInt32LE(RVA + at, optional + directories + directory * 8);
    names.forEach((name, i) => {
      bytes.writeUInt32LE(RVA + text, RAW + at + i * size + field);
      text += bytes.write(`${name}\0`, RAW + text, "latin1");
    });
  };
  table(1, 0, 20, 12, imports);
  table(13, 0x400, 32, 4, delayed);
  return bytes;
}

function check(bytes) {
  const file = path.join(scratch, "cartograph.exe");
  fs.writeFileSync(file, bytes);
  return spawnSync(process.execPath, [SCRIPT, file], { encoding: "utf8" });
}

// ── What it reads ──────────────────────────────────────────────────────

test("every import is read, delay-loaded ones too, in both PE formats", () => {
  for (const plus of [true, false]) {
    const bytes = pe({ imports: ["KERNEL32.dll", "ntdll.dll"], delayed: ["WS2_32.dll"], plus });
    assert.deepStrictEqual(importedDlls(bytes), ["KERNEL32.dll", "ntdll.dll", "WS2_32.dll"]);
  }
});

test("only what the redistributable installs is refused", () => {
  const refused = ["VCRUNTIME140.dll", "vcruntime140_1.dll", "VCRUNTIME140D.dll", "MSVCP140.dll", "MSVCR120.dll", "ucrtbased.dll"];
  const allowed = ["KERNEL32.dll", "msvcrt.dll", "ucrtbase.dll", "api-ms-win-crt-heap-l1-1-0.dll", "bcryptprimitives.dll"];
  assert.deepStrictEqual(redistributable([...refused, ...allowed]), refused);
});

// ── What it says ───────────────────────────────────────────────────────

test("a binary that needs only Windows passes, and its imports are listed", () => {
  const r = check(pe({ imports: ["KERNEL32.dll", "ntdll.dll"] }));
  assert.strictEqual(r.status, 0, r.stderr);
  assert.ok(r.stdout.includes("KERNEL32.dll, ntdll.dll"), r.stdout);
});

test("a binary that needs the runtime fails, and the file is named", () => {
  for (const tables of [
    { imports: ["KERNEL32.dll", "VCRUNTIME140.dll"] },
    { imports: ["KERNEL32.dll"], delayed: ["VCRUNTIME140.dll"] },
  ]) {
    const r = check(pe(tables));
    assert.strictEqual(r.status, 1);
    assert.ok(r.stderr.includes("VCRUNTIME140.dll"), r.stderr);
  }
});

test("a file it cannot read is never a pass", () => {
  const cut = pe({ imports: ["KERNEL32.dll"] });
  for (const bytes of [Buffer.alloc(0), Buffer.from("#!/bin/sh\n"), cut.subarray(0, 0x90), cut.subarray(0, 0x410), pe()]) {
    assert.strictEqual(check(bytes).status, 2);
  }
  assert.strictEqual(spawnSync(process.execPath, [SCRIPT, path.join(scratch, "absent.exe")]).status, 2);
  assert.strictEqual(spawnSync(process.execPath, [SCRIPT]).status, 2);
});

// ── The release workflow builds and checks that way ────────────────────

test("the release builds the runtime in, then checks the binary before packaging it", () => {
  const workflow = fs.readFileSync(path.join(__dirname, "..", "workflows", "release.yml"), "utf8");
  const steps = workflow.slice(0, workflow.indexOf("\n  publish:")).split(/\n {6}- /);
  const index = (text) => {
    const at = steps.findIndex((step) => step.includes(text));
    assert.ok(at >= 0, `no build step has "${text}"`);
    return at;
  };
  const build = index("run: cargo build --release");
  const verify = index("node .github/scripts/windows-runtime-imports.js");
  const pack = index("mkdir -p dist");
  assert.ok(
    /^ +CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: "-C target-feature=\+crt-static"$/m.test(steps[build]),
    "the build does not link the runtime statically",
  );
  // Cargo ignores the per-target flags when this is set, even to nothing.
  assert.ok(!/^ *RUSTFLAGS:/m.test(workflow), "RUSTFLAGS would switch the static runtime off");
  assert.ok(steps[verify].includes("if: matrix.target == 'x86_64-pc-windows-msvc'"));
  assert.ok(workflow.includes("target: x86_64-pc-windows-msvc"), "the Windows target was renamed");
  assert.ok(build < verify && verify < pack, "the check must run between build and package");
});

fs.rmSync(scratch, { recursive: true, force: true });

if (failures > 0) {
  console.error(`\n${failures} test(s) failed`);
  process.exit(1);
}
console.log("\nall Windows runtime-import tests passed");
