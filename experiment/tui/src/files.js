// The folder browser's view of the disk: list a directory, and say whether it
// looks like a project Cartograph can read. DEMO.

import fs from "node:fs";
import path from "node:path";

/** Trees Cartograph itself skips (discovery.rs); the scan skips them too. */
const SKIP = new Set(["node_modules", ".git", "dist", "build", "coverage", "target", "__pycache__", "site-packages", "venv", ".venv", "migrations"]);
const SOURCE = { ".ts": "TypeScript", ".tsx": "TypeScript", ".mts": "TypeScript", ".cts": "TypeScript", ".py": "Python", ".pyi": "Python" };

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
    .map((d) => ({ name: d.name, dir: d.isDirectory(), lang: SOURCE[path.extname(d.name).toLowerCase()] ?? null }))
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
        if (!SKIP.has(n.name) && !n.name.startsWith(".")) stack.push(path.join(d, n.name));
      } else {
        const lang = SOURCE[path.extname(n.name).toLowerCase()];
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
