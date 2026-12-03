// The engine bridge: runs the real Cartograph binary and returns its JSON.
//
// DEMO. No analysis happens here or anywhere in this interface: every result
// is the native binary's own `--json` output, found by the npm launcher's
// resolver (npm/lib/resolve.js), so the interface and `cartograph` on the
// command line can never disagree.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const here = path.dirname(fileURLToPath(import.meta.url));
const launcherRoot = path.join(here, "..", "..", "..", "npm");
const { resolveBinary } = require(path.join(launcherRoot, "lib", "resolve.js"));

/** The binary this interface runs, or an error saying how to provide one. */
export function findEngine() {
  return resolveBinary({ root: launcherRoot });
}

/**
 * Runs `cartograph <args> --json` in `cwd`. Resolves to
 * `{ ok, json, ms, code }` or `{ ok: false, error, hint, ms, code }`.
 */
export function run(binary, args, cwd) {
  const started = Date.now();
  return new Promise((resolve) => {
    let out = "";
    let err = "";
    let child;
    try {
      child = spawn(binary, [...args, "--json"], { cwd, windowsHide: true });
    } catch (e) {
      resolve({ ok: false, error: String(e.message || e), ms: 0, code: -1 });
      return;
    }
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.on("error", (e) => resolve({ ok: false, error: String(e.message || e), ms: Date.now() - started, code: -1 }));
    child.on("close", (code) => {
      const ms = Date.now() - started;
      let json = null;
      try {
        json = JSON.parse(out);
      } catch {
        // Not JSON: report what the engine said.
      }
      if (json && Array.isArray(json.errors) && json.errors.length > 0) {
        const e = json.errors[0];
        resolve({ ok: false, error: e.message, hint: e.hint, codeName: e.code, candidates: e.candidates, ms, code });
      } else if (json) {
        resolve({ ok: true, json, ms, code });
      } else {
        resolve({ ok: false, error: (err || out || `the engine exited with code ${code}`).trim().split("\n").slice(-3).join(" "), ms, code });
      }
    });
  });
}

/**
 * The map helper (scene/, cartograph-scene): prints a repository's map with
 * the layout engine's positions. `CARTOGRAPH_SCENE` overrides where it is.
 */
export function findScene() {
  const exe = process.platform === "win32" ? "cartograph-scene.exe" : "cartograph-scene";
  const candidates = [
    process.env.CARTOGRAPH_SCENE,
    path.join(here, "..", "scene", "target", "release", exe),
    path.join(here, "..", "scene", "target", "debug", exe),
  ].filter(Boolean);
  for (const c of candidates) {
    try {
      if (require("node:fs").existsSync(c)) return { path: c };
    } catch {
      // try the next
    }
  }
  return { error: "The map helper is not built. In experiment/tui/scene run: cargo build --release --offline" };
}

/** Runs the map helper on `cwd`. Same result shape as `run`. */
export function runScene(binary, cwd) {
  const started = Date.now();
  return new Promise((resolve) => {
    let out = "";
    const child = spawn(binary, ["."], { cwd, windowsHide: true });
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (d) => (out += d));
    child.on("error", (e) => resolve({ ok: false, error: String(e.message || e), ms: Date.now() - started }));
    child.on("close", (code) => {
      const ms = Date.now() - started;
      try {
        const json = JSON.parse(out);
        if (json.errors?.length) resolve({ ok: false, error: json.errors[0].message, hint: json.errors[0].hint, ms, code });
        else resolve({ ok: true, json, ms, code });
      } catch {
        resolve({ ok: false, error: `the map helper exited with code ${code}`, ms, code });
      }
    });
  });
}
