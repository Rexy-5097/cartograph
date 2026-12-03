// A trace drawn as a diagram in the terminal: boxes joined by labelled
// arrows, top to bottom, with a pulse flowing along the links. DEMO.
//
// The diagram is the engine's own trace (`trace --json`): every box is a node
// it reached and every arrow an edge it proved, in its order. Only the
// placement is the interface's: depth goes down, branches spread sideways,
// each branch in its own column. A part reached by two branches appears in
// both, as the trace reports it.

import { GOLD, KHAKI, LAVENDER, LIGHT, ORANGE, PINK, SKY } from "./render.js";

const NODE = { table: GOLD, class: LAVENDER, function: LIGHT, method: LIGHT, route: ORANGE };
const EDGE = { "http-call": PINK, "orm-access": SKY, queries: GOLD, call: KHAKI };
const LABEL = { "http-call": "web request", "orm-access": "uses data", queries: "stored in", call: "calls" };

const BOX_H = 4; // border, name, kind, border
const LINK_H = 3; // rows between a box and its children
const GAP = 4; // columns between boxes side by side

/** The trace as a tree: `{ node, edge?, stop?, children }`. */
function tree(result) {
  const grow = (step) => ({ node: step.to, edge: step.edge, stop: step.stop, children: (step.next ?? []).map(grow) });
  return { node: result.from, children: (result.steps ?? []).map(grow) };
}

const leaves = (t) => (t.children.length === 0 ? 1 : t.children.reduce((sum, c) => sum + leaves(c), 0));
const depth = (t) => (t.children.length === 0 ? 0 : 1 + Math.max(...t.children.map(depth)));
const base = (file) => (file ? file.split(/[\\/]/).pop() : "");
const kindLine = (node) => [node?.kind, node?.file ? `${base(node.file)}:${node.line ?? ""}` : ""].filter(Boolean).join("  ");
/** The kind, whole, then as much of the file's end as fits ("class  …ews.py:74"). */
const kindFit = (node, w) => {
  const kind = node?.kind ?? "";
  if (!node?.file) return cut(kind, w);
  const where = `${base(node.file)}:${node.line ?? ""}`;
  const room = w - kind.length - 2;
  if (room < 5) return cut(kind, w);
  return `${kind}  ${where.length > room ? `…${where.slice(where.length - room + 1)}` : where}`;
};
/** Every box's text, so boxes can be as wide as their longest line. */
const names = (t) => [t.node?.name ?? "?", kindLine(t.node), ...t.children.flatMap(names)];
const cut = (text, w) => (text.length > w ? `${text.slice(0, Math.max(1, w - 1))}…` : text);
/**
 * Shortens in the middle, keeping the start and the end: names that share a
 * prefix (code_references_scannedcodereferences, code_references_vcsrepository)
 * stay tell-apart-able in a narrow box.
 */
const squeeze = (text, w) => {
  if (text.length <= w) return text;
  if (w < 8) return cut(text, w);
  const tail = Math.ceil((w - 1) * 0.55);
  return `${text.slice(0, w - 1 - tail)}…${text.slice(text.length - tail)}`;
};

/**
 * Lines for the output pane: the diagram, fitted to `width`, with the pulse
 * at `frame`. Returns `{ lines, shown, total }`; `shown < total` when only
 * the first branches fit.
 */
export function traceDiagram(json, width, frame = 0) {
  const result = json.result ?? {};
  const root = tree(result);
  const total = leaves(root);

  // Box width: the longest name, within limits, shrunk to fit the branches.
  const longest = Math.max(...names(root).map((n) => n.length));
  let bw = Math.min(30, Math.max(22, longest + 4));
  let fit = Math.max(1, Math.floor((width + GAP) / (bw + GAP)));
  if (fit < total) {
    bw = Math.max(14, Math.floor((width + GAP) / total) - GAP);
    fit = Math.max(1, Math.floor((width + GAP) / (bw + GAP)));
  }

  // Columns: each leaf its own; a parent sits over its first child.
  let next = 0;
  const place = (t, d) => {
    t.depth = d;
    if (t.children.length === 0) {
      t.col = next++;
    } else {
      t.children.forEach((c) => place(c, d + 1));
      t.col = t.children[0].col;
    }
  };
  place(root, 0);
  const shown = Math.min(total, fit);
  const cols = shown;
  // Room for the last column's link labels, which sit right of its arrows.
  const W = Math.min(Math.max(width, bw), Math.max(cols * (bw + GAP) - GAP, (cols - 1) * (bw + GAP) + Math.floor(bw / 2) + 2 + 12));
  const H = (depth(root) + 1) * (BOX_H + LINK_H) - LINK_H;

  // The canvas: one cell per character, each with its style.
  const grid = Array.from({ length: H }, () => Array.from({ length: W }, () => ({ ch: " " })));
  const put = (x, y, ch, style = {}) => {
    if (y >= 0 && y < H && x >= 0 && x < W) grid[y][x] = { ch, ...style };
  };
  const text = (x, y, str, style) => [...str].forEach((ch, i) => put(x + i, y, ch, style));
  const xOf = (col) => col * (bw + GAP);

  const box = (t) => {
    if (t.col >= cols) return;
    const x = xOf(t.col);
    const y = t.depth * (BOX_H + LINK_H);
    const color = NODE[t.node?.kind] ?? LIGHT;
    put(x, y, "╭", { c: color });
    put(x + bw - 1, y, "╮", { c: color });
    put(x, y + 3, "╰", { c: color });
    put(x + bw - 1, y + 3, "╯", { c: color });
    for (let i = 1; i < bw - 1; i++) {
      put(x + i, y, "─", { c: color });
      put(x + i, y + 3, "─", { c: color });
    }
    for (const r of [1, 2]) {
      put(x, y + r, "│", { c: color });
      put(x + bw - 1, y + r, "│", { c: color });
    }
    text(x + 2, y + 1, squeeze(t.node?.name ?? "?", bw - 4), { c: color, b: true });
    text(x + 2, y + 2, kindFit(t.node, bw - 4), { d: true });
  };

  // Links: each a path of cells from the parent's bottom to the child's top,
  // kept in order so the pulse can run along it.
  const links = [];
  const link = (parent, child) => {
    if (child.col >= cols) return;
    const color = EDGE[child.edge?.kind] ?? KHAKI;
    const px = xOf(parent.col) + Math.floor(bw / 2);
    const cx = xOf(child.col) + Math.floor(bw / 2);
    const y0 = parent.depth * (BOX_H + LINK_H) + BOX_H;
    const cells = [];
    if (cx === px) {
      cells.push([px, y0, "│"], [px, y0 + 1, "│"], [px, y0 + 2, "▼"]);
    } else {
      cells.push([px, y0, "├"]);
      for (let x = px + 1; x < cx; x++) cells.push([x, y0, "─"]);
      cells.push([cx, y0, "╮"], [cx, y0 + 1, "│"], [cx, y0 + 2, "▼"]);
    }
    links.push({ cells, color, phase: parent.depth * 3 });
    const label = LABEL[child.edge?.kind] ?? child.edge?.kind ?? "";
    text(cx + 2, y0 + 1, cut(label, bw - 2), { c: color });
    if (child.children.length === 0 && child.stop && child.stop !== "chain-end") {
      text(xOf(child.col) + 1, child.depth * (BOX_H + LINK_H) + BOX_H, cut(`stops: ${child.stop}`, bw - 2), { c: KHAKI, d: true });
    }
  };

  const walk = (t) => {
    box(t);
    t.children.forEach((c) => {
      link(t, c);
      walk(c);
    });
  };
  walk(root);

  // Draw the links, then a branch's junction where it also continues down.
  for (const { cells, color, phase } of links) {
    cells.forEach(([x, y, ch], i) => {
      const lit = (i + phase - frame) % 6 === 0 || (i + phase - frame) % 6 === -0;
      const existing = grid[y]?.[x]?.ch;
      // Shared junctions: a straight link and a branch make "├"; a corner
      // that a further branch runs through becomes "┬".
      let glyph = ch;
      if (existing === "├" || (existing === "│" && ch === "├")) glyph = "├";
      else if ((existing === "╮" && ch === "─") || (existing === "─" && ch === "╮") || existing === "┬") glyph = "┬";
      put(x, y, glyph, lit ? { c: color, b: true, pulse: true } : { c: color, d: true });
    });
  }

  // The canvas as lines of styled segments; a pulsing cell shows as a dot.
  const lines = grid.map((row) => {
    const segs = [];
    for (const cell of row) {
      const ch = cell.pulse && "│─".includes(cell.ch) ? "●" : cell.ch;
      const last = segs[segs.length - 1];
      if (last && last.c === cell.c && last.b === cell.b && last.d === cell.d) last.t += ch;
      else segs.push({ t: ch, c: cell.c, b: cell.b, d: cell.d });
    }
    return segs;
  });
  return { lines, shown, total };
}
