// The folder browser's view of the disk: list a directory, and say whether it
// looks like a project Cartograph can read. DEMO.

import fs from "node:fs";
import path from "node:path";

/** Trees Cartograph itself never reads (discovery.rs `ALWAYS_SKIPPED`); the scan skips them too. Exported for test/files.js, which compares it with discovery.rs. */
export const SKIP = new Set(["node_modules", ".git", "__pycache__", "site-packages", "venv", ".venv", "migrations", "cdk.out"]);
/** Build-output names (discovery.rs `OUTPUT_NAMES`): skipped, as discovery.rs does, unless `holdsSource` says otherwise. */
export const OUTPUT = new Set(["build", "dist", "coverage", "target"]);
const SOURCE = { ".ts": "TypeScript", ".tsx": "TypeScript", ".mts": "TypeScript", ".cts": "TypeScript", ".py": "Python", ".pyi": "Python" };

/** Compiled JavaScript: beside a TypeScript file of the same name, it marks that file as output. */
const JAVASCRIPT = new Set([".js", ".mjs", ".cjs", ".jsx"]);
/** `.d.ts`, `.d.mts`, `.d.cts`, and TypeScript 5's `styles.d.css.ts`. */
const isDeclaration = (name) => /\.d\.[mc]?ts$/i.test(name) || /\.d\.[^.]+\.ts$/i.test(name);
/** Lower-cases A-Z only, as Rust's `eq_ignore_ascii_case` compares: `toLowerCase` would also fold non-ASCII letters. */
const asciiLower = (text) => text.replace(/[A-Z]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 32));
const extension = (name) => asciiLower(path.extname(name));
const stem = (name) => asciiLower(name.slice(0, name.length - path.extname(name).length));
/** The record `pip install -t` leaves beside each package it installs: `fastapi-0.110.0.dist-info`. */
const isInstallRecord = (name) => name.length > ".dist-info".length && asciiLower(name).endsWith(".dist-info");

/**
 * Whether `dir` holds the project's own source directly, decided exactly as
 * discovery.rs `holds_source` decides it: `__init__.py` (a Python package), or
 * a TypeScript file that is not a declaration and has no compiled JavaScript
 * twin of the same name beside it, sits directly in it, and no `*.dist-info`
 * directory does (a folder `pip install -t` wrote into).
 */
function holdsSource(dir) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return false;
  }
  if (entries.some((n) => n.isDirectory() && isInstallRecord(n.name))) return false;
  const files = entries.filter((n) => n.isFile()).map((n) => n.name);
  if (files.includes("__init__.py")) return true;
  const twins = new Set(files.filter((f) => JAVASCRIPT.has(extension(f))).map(stem));
  return files.some((f) => SOURCE[extension(f)] === "TypeScript" && !isDeclaration(f) && !twins.has(stem(f)));
}

/** Entries of `dir`: folders first, then files, each alphabetical. */
export function list(dir) {
  let names;
  try {
    names = fs.readdirSync(dir, { withFileTypes: true });
  } catch (e) {
    return { error: e.code === "EACCES" || e.code === "EPERM" ? "No permission to read this folder." : String(e.message) };
  }
  const entries = names
    .filter((d) => !d.name.startsWith("."))
    .map((d) => ({ name: d.name, dir: d.isDirectory(), lang: SOURCE[extension(d.name)] ?? null }))
    .sort((a, b) => Number(b.dir) - Number(a.dir) || a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
  return { entries };
}

/**
 * Counts TypeScript and Python files under `dir`, stopping early so a huge
 * folder never stalls the screen. `{ typescript, python, capped }`.
 */
export function detect(dir, limit = 4000) {
  const counts = { typescript: 0, python: 0, capped: false };
  const stack = [dir];
  let seen = 0;
  while (stack.length > 0) {
    const d = stack.pop();
    let names;
    try {
      names = fs.readdirSync(d, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const n of names) {
      if (++seen > limit) {
        counts.capped = true;
        return counts;
      }
      if (n.isDirectory()) {
        const sub = path.join(d, n.name);
        const skipped = SKIP.has(n.name) || n.name.startsWith(".") || (OUTPUT.has(n.name) && !holdsSource(sub));
        if (!skipped) stack.push(sub);
      } else {
        const lang = SOURCE[extension(n.name)];
        if (lang === "TypeScript") counts.typescript++;
        else if (lang === "Python") counts.python++;
      }
    }
  }
  return counts;
}

/** Completes the last word of a `cd` argument to a folder name, if unique. */
export function complete(cwd, partial) {
  const target = path.resolve(cwd, partial || ".");
  const base = partial.endsWith("/") || partial.endsWith("\\") || partial === "" ? target : path.dirname(target);
  const stem = partial.endsWith("/") || partial.endsWith("\\") || partial === "" ? "" : path.basename(target);
  const { entries } = list(base);
  if (!entries) return null;
  const hits = entries.filter((e) => e.dir && e.name.toLowerCase().startsWith(stem.toLowerCase()));
  if (hits.length !== 1) return hits.length > 1 ? { many: hits.map((h) => h.name) } : null;
  const head = partial.slice(0, partial.length - stem.length);
  return { value: `${head}${hits[0].name}/` };
}
