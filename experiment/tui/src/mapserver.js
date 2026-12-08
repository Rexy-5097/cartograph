// The map in the browser, served from this computer. DEMO.
//
// `m` in the interface starts this once per session: a web server bound to
// 127.0.0.1 only (nothing on the network can reach it), with two routes, the
// page (map.html, the website's real-project map as a standalone page) and
// its data (/map.json, in the website's format). The data is the map
// helper's output for the folder you are in: positions from Cartograph's own
// layout, links as the engine proved them. Nothing is uploaded and the page
// loads nothing from the internet.

import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const PAGE = path.join(here, "map.html");
/** The page's scripts, each on one exact route: the shared map (it lives with the website) and three.js. */
const SCRIPTS = new Map([
  ["/map3d.js", path.join(here, "../../../docs/.vitepress/theme/map3d/map3d.js")],
  ["/vendor/three.module.js", path.join(here, "../node_modules/three/build/three.module.js")],
  ["/vendor/addons/controls/OrbitControls.js", path.join(here, "../node_modules/three/examples/jsm/controls/OrbitControls.js")],
]);
/** A fixed port so the address stays the same between sessions; another if it is taken. */
const PORT = 7317;

const EDGE_KINDS = ["http-call", "orm-access", "queries", "call"];
const TEST = /(^|\/)(tests?|__tests__|e2e|testing)\/|(^|\/)test_[^/]*\.py$|_tests?\.py$|(^|\/)conftest\.py$|\.(test|spec)\.[jt]sx?$/i;

function group(kind, file) {
  if (kind === "table") return 4;
  if (kind === "route") return 1;
  if (file && /\.(tsx?|jsx?|mjs|cjs|vue)$/i.test(file)) return 0;
  if (file && file.endsWith(".py")) return kind === "class" ? 3 : 2;
  return 2;
}

/**
 * How much of the map is test code. `mostly` is true when hiding tests would
 * leave nothing worth drawing (no links, or under a tenth of the parts): then
 * the maps show tests from the start, and say so. Cartograph's own repository
 * is like this: its code is Rust, which the engine does not read, so what it
 * maps there is nearly all test fixtures.
 */
export function testShare(json) {
  const scene = json.payload.scene;
  const where = new Map((json.nodes ?? []).map((n) => [n.id, n.file ?? ""]));
  const test = new Set(scene.nodes.filter((n) => TEST.test(where.get(n.id) ?? "")).map((n) => n.id));
  const total = scene.nodes.length;
  const kept = scene.edges.filter((e) => !test.has(e.source) && !test.has(e.target)).length;
  return { total, tests: test.size, mostly: test.size > 0 && (kept === 0 || total - test.size < total * 0.1) };
}

/** The helper's JSON in the website map's format (docs/public/visualizer/flagsmith-map.json). */
export function toMapData(json, folder) {
  const scene = json.payload.scene;
  const where = new Map((json.nodes ?? []).map((n) => [n.id, n]));
  const index = new Map(scene.nodes.map((n, i) => [n.id, i]));
  const t = json.totals ?? {};
  const r = (v) => Math.round(v * 10000) / 10000;
  const share = testShare(json);
  return {
    repository: json.payload.repository,
    folder,
    testsFirst: share.mostly,
    files: t.files ?? json.payload.summary?.files ?? 0,
    totals: { nodes: scene.nodes.length, edges: scene.edges.length, refused: (t.ambiguous ?? 0) + (t.no_match ?? 0) + (t.unsupported ?? 0) },
    groups: ["Screens and UI", "API endpoints", "Server functions", "Server classes", "Database tables"],
    edgeKinds: ["Web request", "Uses data", "Stored in table", "Calls"],
    nodes: scene.nodes.map((n) => {
      const at = where.get(n.id) ?? {};
      const file = at.file ?? "";
      // A whole-file part is named by its file name; the details card has the path.
      const label = n.kind === "file" ? n.label.split(/[\\/]/).pop() : n.label;
      return [r(n.x), r(n.y), group(n.kind, file), file && TEST.test(file) ? 1 : 0, label, n.kind, file ? `${file}${at.line && n.kind !== "file" ? `:${at.line}` : ""}` : ""];
    }),
    edges: scene.edges
      .filter((e) => index.has(e.source) && index.has(e.target))
      .map((e) => {
        const kind = EDGE_KINDS.indexOf(e.kind);
        return [index.get(e.source), index.get(e.target), kind < 0 ? 3 : kind];
      }),
  };
}

let server = null;
let address = null;
let current = null;

/**
 * Serves `data` (from `toMapData`) and resolves to the page's address.
 * The server starts on the first call and is reused; later calls swap the data.
 */
export function serveMap(data) {
  current = JSON.stringify(data);
  if (address) return Promise.resolve(address);
  return new Promise((resolve, reject) => {
    server = http.createServer((req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      const headers = { "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer" };
      // Only this server's own address may ask (ADR-0024): a page elsewhere that points its name at
      // 127.0.0.1 (DNS rebinding) is refused, so it cannot read the map's file paths and names.
      const port = server.address().port;
      if (![`127.0.0.1:${port}`, `localhost:${port}`].includes(req.headers.host ?? "")) {
        res.writeHead(421, headers).end();
        return;
      }
      /** A file from disk, or a short error page if it is missing (never a crash of the interface). */
      const send = (file, type, extra = {}) => {
        let body;
        try {
          body = readFileSync(file);
        } catch {
          res.writeHead(500, { ...headers, "Content-Type": "text/plain; charset=utf-8" });
          res.end("The map's files are missing. Run npm install in experiment/tui, and keep the docs folder beside it.");
          return;
        }
        res.writeHead(200, { ...headers, "Content-Type": type, ...extra });
        res.end(body);
      };
      if (req.method !== "GET") {
        res.writeHead(405, headers).end();
      } else if (url.pathname === "/") {
        // Read on each request, so a change to the page shows on reload.
        send(PAGE, "text/html; charset=utf-8", {
          "Content-Security-Policy": "default-src 'self'; style-src 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; frame-ancestors 'none'",
        });
      } else if (SCRIPTS.has(url.pathname)) {
        send(SCRIPTS.get(url.pathname), "text/javascript; charset=utf-8");
      } else if (url.pathname === "/map.json") {
        res.writeHead(200, { ...headers, "Content-Type": "application/json; charset=utf-8" });
        res.end(current);
      } else {
        res.writeHead(404, headers).end();
      }
    });
    const listen = (port) => {
      server.once("error", (e) => (e.code === "EADDRINUSE" && port !== 0 ? listen(0) : reject(e)));
      server.listen(port, "127.0.0.1", () => {
        address = `http://127.0.0.1:${server.address().port}`;
        resolve(address);
      });
    };
    listen(PORT);
  });
}

/** Opens `url` in the default browser (not when CARTOGRAPH_NO_BROWSER is set, as in the checks). */
export function openBrowser(url) {
  if (process.env.CARTOGRAPH_NO_BROWSER) return false;
  const [cmd, args] =
    process.platform === "win32" ? ["cmd", ["/c", "start", '""', url]] : process.platform === "darwin" ? ["open", [url]] : ["xdg-open", [url]];
  try {
    spawn(cmd, args, { detached: true, stdio: "ignore", windowsHide: true, windowsVerbatimArguments: process.platform === "win32" }).unref();
    return true;
  } catch {
    return false;
  }
}

/** Stops the server (on exit). */
export function stopMap() {
  server?.close();
  server = null;
  address = null;
}
