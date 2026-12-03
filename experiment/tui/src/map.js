// The whole-project map in the terminal, drawn in Braille dots. DEMO.
//
// The same picture as the website's real-project map: every dot is a part of
// the code and every line a proven link, at the positions Cartograph's own
// layout gives them (cartograph-scene, which calls cartograph-desktop),
// spread to fit the frame the same way (each part keeps its direction and
// its order outward from the centre). The colour groups are a presentation
// choice, by file type and kind, as on the website.
//
// Each character cell holds a 2 by 4 grid of Braille dots, so the map has
// eight times the resolution of plain characters. Pulses travel the real
// links to show they carry requests and data.

import { GOLD, LIGHT, PINK } from "./render.js";

/** The website map's group colours. */
export const GROUPS = [
  { name: "Screens and UI", c: "#cd8dbd" },
  { name: "API endpoints", c: "#f4f0e6" },
  { name: "Server functions", c: "#b7b39c" },
  { name: "Server classes", c: "#e9c6e1" },
  { name: "Database tables", c: "#f2dc7d" },
];
const EDGE = { "http-call": "#cd8dbd", "orm-access": "#8fc1e3", queries: "#f2dc7d", call: "#9a9a9a" };
const EDGE_DIM = { "http-call": "#5a4256", "orm-access": "#3c4f5c", queries: "#5e5634", call: "#3a3a3a" };
/** Names sit on a dark backing so they read over the dots. */
const NAME_BG = "#1d1a21";

const TEST = /(^|\/)(tests?|__tests__|e2e|testing)\/|(^|\/)test_[^/]*\.py$|_tests?\.py$|(^|\/)conftest\.py$|\.(test|spec)\.[jt]sx?$/i;

function group(kind, file) {
  if (kind === "table") return 4;
  if (kind === "route") return 1;
  if (file && /\.(tsx?|jsx?|mjs|cjs|vue)$/i.test(file)) return 0;
  if (file && file.endsWith(".py")) return kind === "class" ? 3 : 2;
  return 2;
}

/**
 * Builds the map's structure from the helper's JSON, for the given filter.
 * Positions are fitted to the unit square (see the module comment).
 */
export function prepare(json, showTests) {
  const scene = json.payload.scene;
  const files = new Map((json.nodes ?? []).map((n) => [n.id, n]));
  const all = scene.nodes.map((n) => {
    const at = files.get(n.id) ?? {};
    return { id: n.id, x: n.x, y: n.y, label: n.label, kind: n.kind, file: at.file, line: at.line, test: !!(at.file && TEST.test(at.file)), g: group(n.kind, at.file) };
  });
  const nodes = all.filter((n) => showTests || !n.test);
  const index = new Map(nodes.map((n, i) => [n.id, i]));
  const edges = scene.edges
    .filter((e) => index.has(e.source) && index.has(e.target))
    .map((e) => ({ a: index.get(e.source), b: index.get(e.target), kind: e.kind }));
  const incoming = new Array(nodes.length).fill(0);
  const degree = new Array(nodes.length).fill(0);
  const near = nodes.map(() => new Set());
  for (const e of edges) {
    incoming[e.b]++;
    degree[e.a]++;
    degree[e.b]++;
    near[e.a].add(e.b);
    near[e.b].add(e.a);
  }

  // Spread to fit: each part's distance from the centre becomes its rank among
  // all distances; directions and outward order are kept. Parts sharing one
  // position fan out slightly.
  const median = (xs) => {
    const v = [...xs].sort((p, q) => p - q);
    return v.length ? v[(v.length / 2) | 0] : 0;
  };
  const mx = median(nodes.map((n) => n.x));
  const my = median(nodes.map((n) => n.y));
  const order = nodes.map((n, i) => ({ i, r: Math.hypot(n.x - mx, n.y - my) })).sort((p, q) => p.r - q.r);
  const rank = new Array(nodes.length);
  order.forEach(({ i }, k) => (rank[i] = Math.sqrt((k + 0.5) / Math.max(1, order.length))));
  const shared = new Map();
  const warped = nodes.map((n, i) => {
    const dx = n.x - mx;
    const dy = n.y - my;
    const r = Math.hypot(dx, dy);
    const key = `${n.x.toFixed(3)},${n.y.toFixed(3)}`;
    const dup = shared.get(key) ?? 0;
    shared.set(key, dup + 1);
    const jitter = dup > 0 ? 0.012 * Math.sqrt(dup) : 0;
    const fan = dup * 2.39996;
    return { x: (r ? dx / r : 0) * rank[i] + Math.cos(fan) * jitter, y: (r ? dy / r : 0) * rank[i] + Math.sin(fan) * jitter };
  });
  const xs = warped.map((p) => p.x);
  const ys = warped.map((p) => p.y);
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  nodes.forEach((n, i) => {
    n.u = (warped[i].x - x0) / Math.max(1e-6, x1 - x0);
    n.v = (warped[i].y - y0) / Math.max(1e-6, y1 - y0);
  });
  const hubs = nodes.map((_, i) => i).sort((p, q) => incoming[q] - incoming[p] || degree[q] - degree[p]);
  const counts = GROUPS.map((_, g) => nodes.filter((n) => n.g === g).length);
  return { nodes, edges, incoming, degree, near, hubs, counts, tests: all.filter((n) => n.test).length, repo: json.payload.repository, total: { nodes: all.length, edges: scene.edges.length } };
}

/** Finds a part by name: exact first, then ignoring case. -1 when absent. */
export function findPart(prep, name) {
  const exact = prep.nodes.findIndex((n) => n.label === name);
  if (exact >= 0) return exact;
  const lower = name.toLowerCase();
  return prep.nodes.findIndex((n) => n.label.toLowerCase() === lower);
}

const BIT = [
  [0x01, 0x02, 0x04, 0x40],
  [0x08, 0x10, 0x20, 0x80],
];

/**
 * Draws the map into `width` by `height` character cells. `view` is
 * `{ zoom, cx, cy, focus }`: the zoom, the unit-square point at the centre,
 * and the part to light with its neighbours (-1 for none).
 */
export function drawMap(prep, width, height, frame, view) {
  const PW = width * 2;
  const PH = height * 4;
  const cells = width * height;
  const bits = new Uint8Array(cells);
  const color = new Array(cells).fill(null);
  const rank = new Uint8Array(cells); // what owns a cell's colour: 1 link, 2 pulse, 3 part
  const bold = new Uint8Array(cells);
  const { zoom, cx, cy, focus } = view;
  const pad = 3;
  const sx = (u) => Math.round(pad + ((u - cx) * zoom + 0.5) * (PW - 1 - 2 * pad));
  const sy = (v) => Math.round(pad + ((v - cy) * zoom + 0.5) * (PH - 1 - 2 * pad));
  const dot = (x, y, c, r, b = false) => {
    if (x < 0 || y < 0 || x >= PW || y >= PH) return;
    const cell = (y >> 2) * width + (x >> 1);
    bits[cell] |= BIT[x & 1][y & 3];
    if (r >= rank[cell]) {
      rank[cell] = r;
      color[cell] = c;
      bold[cell] = b ? 1 : 0;
    }
  };
  const pos = prep.nodes.map((n) => [sx(n.u), sy(n.v)]);
  const lit = (i) => focus < 0 || i === focus || prep.near[focus]?.has(i);

  // Links, as dot-lines, faint; those of the chosen part bright.
  prep.edges.forEach((e) => {
    const on = focus >= 0 && (e.a === focus || e.b === focus);
    if (focus >= 0 && !on) return;
    let [x, y] = pos[e.a];
    const [x2, y2] = pos[e.b];
    const dx = Math.abs(x2 - x);
    const dy = -Math.abs(y2 - y);
    const stepX = x < x2 ? 1 : -1;
    const stepY = y < y2 ? 1 : -1;
    let err = dx + dy;
    const c = on ? EDGE[e.kind] : EDGE_DIM[e.kind] ?? "#4a4a4a";
    for (let guard = 0; guard < 4000; guard++) {
      // Faint links are dotted (every other dot), so the picture stays light.
      if (on || (x + y) % 3 === 0) dot(x, y, c, 1);
      if (x === x2 && y === y2) break;
      const e2 = 2 * err;
      if (e2 >= dy) {
        err += dy;
        x += stepX;
      }
      if (e2 <= dx) {
        err += dx;
        y += stepY;
      }
    }
  });

  // Pulses: requests and data travelling the real links (stateless, from frame).
  const live = focus >= 0 ? prep.edges.filter((e) => e.a === focus || e.b === focus) : prep.edges;
  const count = Math.min(live.length, Math.max(6, Math.round(live.length / 12)));
  const T = 18;
  for (let p = 0; p < count; p++) {
    const f = frame + p * 7;
    const e = live[(p * 7919 + Math.floor(f / T) * 104729) % live.length];
    const t = (f % T) / T;
    const [ax, ay] = pos[e.a];
    const [bx, by] = pos[e.b];
    const x = Math.round(ax + (bx - ax) * t);
    const y = Math.round(ay + (by - ay) * t);
    for (const [ox, oy] of [[0, 0], [1, 0], [0, 1], [1, 1]]) dot(x + ox, y + oy, EDGE[e.kind] ?? PINK, 2, true);
  }

  // Parts: a dot, a small blob, or a larger one for the most depended on.
  prep.nodes.forEach((n, i) => {
    const [x, y] = pos[i];
    const c = lit(i) ? GROUPS[n.g].c : "#555555";
    const big = width >= 120 ? 1 : 0;
    const size = prep.incoming[i] >= 40 ? 2 + big : prep.incoming[i] >= 12 ? 1 + big : prep.incoming[i] >= 3 || n.g === 4 ? 1 : 0;
    for (let ox = -size; ox <= size; ox++) {
      for (let oy = -size; oy <= size; oy++) {
        if (Math.abs(ox) + Math.abs(oy) <= size + (size > 1 ? 1 : 0)) dot(x + ox, y + oy, c, 3, i === focus || prep.incoming[i] >= 40);
      }
    }
  });

  // The grid as text: a Braille character per cell, in its owner's colour.
  const grid = Array.from({ length: height }, (_, row) =>
    Array.from({ length: width }, (_, col) => {
      const cell = row * width + col;
      return bits[cell] ? { ch: String.fromCodePoint(0x2800 + bits[cell]), c: color[cell], b: !!bold[cell] } : { ch: " " };
    }),
  );

  // Names: the most connected (more as you zoom in), or the chosen part and its
  // neighbours; never on top of each other.
  const placed = [];
  const name = (i, c, b) => {
    const [x, y] = pos[i];
    const row = y >> 2;
    const text = ` ${prep.nodes[i].label} `;
    if (row < 0 || row >= height) return false;
    // Right of the dot, or left of it near the right edge; never over another name.
    for (const col of [(x >> 1) + 2, (x >> 1) - 1 - text.length]) {
      if (col < 0 || col + text.length > width) continue;
      const box = { l: col - 2, r: col + text.length + 1, row };
      if (placed.some((o) => Math.abs(o.row - row) <= 1 && box.l < o.r && box.r > o.l)) continue;
      placed.push(box);
      [...text].forEach((ch, k) => (grid[row][col + k] = { ch, c, b, bg: NAME_BG }));
      return true;
    }
    return false;
  };
  if (focus >= 0) {
    name(focus, PINK, true);
    const most = Math.max(12, Math.round((width * height) / 200));
    [...prep.near[focus]].sort((p, q) => prep.incoming[q] - prep.incoming[p]).slice(0, most).forEach((i) => name(i, GROUPS[prep.nodes[i].g].c, true));
  } else {
    // More names on a bigger screen and as you zoom in; the rest wait their turn.
    const budget = Math.round(((width * height) / 260) * Math.min(zoom, 4));
    let shown = 0;
    for (const i of prep.hubs) {
      if (shown >= budget) break;
      const [x, y] = pos[i];
      if (x < 0 || y < 0 || x >= PW || y >= PH) continue;
      if (name(i, GROUPS[prep.nodes[i].g].c, prep.incoming[i] >= 12)) shown++;
    }
  }

  return grid.map((row) => {
    const segs = [];
    for (const cell of row) {
      const last = segs[segs.length - 1];
      if (last && last.c === cell.c && last.b === cell.b && last.bg === cell.bg) last.t += cell.ch;
      else segs.push({ t: cell.ch, c: cell.c, b: cell.b, bg: cell.bg });
    }
    return segs;
  });
}

/** The legend under the map: groups with their counts, and how to move. */
export function legend(prep, view, showTests, full = false) {
  const s = (t, st = {}) => ({ t, ...st });
  const groups = GROUPS.flatMap((g, i) => (prep.counts[i] ? [s("● ", { c: g.c }), s(`${g.name} ${prep.counts[i].toLocaleString("en-GB")}   `, { d: true })] : []));
  const shown = `${prep.nodes.length.toLocaleString("en-GB")} parts, ${prep.edges.length.toLocaleString("en-GB")} links shown`;
  const tests = showTests ? "tests shown" : `${prep.tests.toLocaleString("en-GB")} test parts hidden`;
  const focus = view.focus >= 0 ? prep.nodes[view.focus] : null;
  return [
    [s(" "), ...groups],
    focus
      ? [s(` ${focus.label}`, { c: PINK, b: true }), s(`  ${focus.kind}  ${focus.file ? `${focus.file}:${focus.line ?? ""}` : ""}`, { d: true }), s(`   ${prep.incoming[view.focus]} depend on it · uses ${prep.degree[view.focus] - prep.incoming[view.focus]}`, { c: GOLD })]
      : [s(` ${shown}`, { c: LIGHT }), s(`  ·  ${tests}  ·  zoom ${view.zoom.toFixed(1)}×`, { d: true })],
    full
      ? [s(" arrows", { c: PINK }), s(" move   ", { d: true }), s("+ −", { c: PINK }), s(" zoom   ", { d: true }), s("0", { c: PINK }), s(" fit   ", { d: true }), s("/", { c: PINK }), s(" find a part   ", { d: true }), s("c", { c: PINK }), s(" clear   ", { d: true }), s("t", { c: PINK }), s(" tests   ", { d: true }), s("Esc", { c: PINK }), s(" back", { d: true })]
      : [s("Tab", { c: PINK }), s(" to the map, then  ", { d: true }), s("f", { c: PINK }), s(" full screen  ", { d: true }), s("arrows", { c: PINK }), s(" move  ", { d: true }), s("+ −", { c: PINK }), s(" zoom  ", { d: true }), s("0", { c: PINK }), s(" fit", { d: true })],
  ];
}
