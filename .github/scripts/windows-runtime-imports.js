#!/usr/bin/env node
"use strict";

// Fails when a Windows binary needs the Visual C++ runtime installed.
//
// A Windows without the Visual C++ Redistributable has no VCRUNTIME140.dll,
// and a binary that imports it does not start there. Every GitHub runner has
// the file, so no smoke test can show this: the import table has to be read.
//
//   node windows-runtime-imports.js path/to/cartograph.exe
//
// Exit 0: no such import. 1: at least one, named. 2: the file could not be
// read as a Windows binary that imports anything, which is never a pass.

const fs = require("fs");

// What the redistributable installs, and the debug runtime. `msvcrt.dll` and
// `api-ms-win-crt-*` are part of Windows 10 and later, so they are not here.
const REDISTRIBUTABLE =
  /^(vcruntime|msvcp|msvcr\d|concrt|vccorlib|vcomp|vcamp|mfc|atl\d|ucrtbased)/i;

/** The DLL names a PE file imports, delay-loaded ones included. */
function importedDlls(bytes) {
  if (bytes.toString("latin1", 0, 2) !== "MZ") throw new Error("not a Windows binary (no MZ)");
  const pe = bytes.readUInt32LE(0x3c);
  if (bytes.toString("latin1", pe, pe + 4) !== "PE\0\0") {
    throw new Error("not a Windows binary (no PE header)");
  }
  const sectionCount = bytes.readUInt16LE(pe + 6);
  const optional = pe + 24;
  const magic = bytes.readUInt16LE(optional);
  if (magic !== 0x20b && magic !== 0x10b) throw new Error(`unknown PE format 0x${magic.toString(16)}`);
  // The data directories follow the header's fixed part: 112 bytes in PE32+, 96 in PE32.
  const directories = optional + (magic === 0x20b ? 112 : 96);
  const directoryCount = bytes.readUInt32LE(directories - 4);
  const sections = optional + bytes.readUInt16LE(pe + 20);

  /** Where an address in the loaded image is in the file. */
  const offsetOf = (rva) => {
    for (let i = 0; i < sectionCount; i += 1) {
      const at = sections + i * 40;
      const start = bytes.readUInt32LE(at + 12);
      const size = bytes.readUInt32LE(at + 16);
      if (rva >= start && rva < start + size) return rva - start + bytes.readUInt32LE(at + 20);
    }
    throw new Error(`address 0x${rva.toString(16)} is in no section`);
  };
  /** The names in one table of descriptors, which ends at one without a name. */
  const names = (directory, descriptorSize, nameField) => {
    if (directory >= directoryCount) return [];
    const table = bytes.readUInt32LE(directories + directory * 8);
    if (table === 0) return [];
    const found = [];
    for (let at = offsetOf(table); ; at += descriptorSize) {
      const name = bytes.readUInt32LE(at + nameField);
      if (name === 0) return found;
      const start = offsetOf(name);
      const end = bytes.indexOf(0, start);
      if (end < 0) throw new Error("an import's name does not end");
      found.push(bytes.toString("latin1", start, end));
    }
  };
  // Directory 1 holds the imports, directory 13 the delay-loaded ones.
  return [...names(1, 20, 12), ...names(13, 32, 4)];
}

/** Those of the names that only the Visual C++ Redistributable provides. */
function redistributable(dlls) {
  return dlls.filter((name) => REDISTRIBUTABLE.test(name));
}

function main(file) {
  if (file === undefined) {
    console.error("usage: windows-runtime-imports.js BINARY");
    return 2;
  }
  let dlls;
  try {
    dlls = importedDlls(fs.readFileSync(file));
    if (dlls.length === 0) throw new Error("no imports found, and every Windows program has some");
  } catch (error) {
    console.error(`error: ${file}: ${error.message}`);
    return 2;
  }
  const missing = redistributable(dlls);
  if (missing.length > 0) {
    console.error(
      `error: ${file} needs ${missing.join(", ")}, which a Windows without the ` +
        "Visual C++ Redistributable does not have. Build it with -C target-feature=+crt-static.",
    );
    return 1;
  }
  console.log(`${file} needs no Visual C++ runtime. It imports: ${dlls.join(", ")}`);
  return 0;
}

if (require.main === module) process.exit(main(process.argv[2]));

module.exports = { importedDlls, redistributable };
