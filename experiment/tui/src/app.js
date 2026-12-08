// The Cartograph terminal interface. DEMO, for feedback before it ships.
//
// One screen: a folder browser on the left, the engine's output on the
// right, and a prompt at the bottom that takes terminal-style commands
// (cd, ls, analyze, trace, blast, gaps). Every result comes from the native
// binary (engine.js); this file only lays it out.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Box, Text, useApp, useInput, useStdout } from "ink";

import { findEngine, findScene, run, runScene } from "./engine.js";
import { complete, detect, list } from "./files.js";
import * as R from "./render.js";
import { traceDiagram } from "./diagram.js";
import { drawMap, findPart, legend, prepare } from "./map.js";
import { openBrowser, serveMap, testShare, toMapData } from "./mapserver.js";

const h = React.createElement;
const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const VERSION = "0.1.0";

function useSize() {
  const { stdout } = useStdout();
  const [size, setSize] = useState({ cols: stdout.columns || 100, rows: stdout.rows || 30 });
  useEffect(() => {
    const on = () => setSize({ cols: stdout.columns || 100, rows: stdout.rows || 30 });
    stdout.on("resize", on);
    return () => stdout.off("resize", on);
  }, [stdout]);
  return size;
}

/** One output line: its segments, cut to the pane's width. */
function Line({ segs }) {
  return h(
    Text,
    { wrap: "truncate" },
    // An empty line still takes its row.
    ...(segs.every((x) => !x.t) ? [h(Text, { key: 0 }, " ")] : segs.map((x, i) => h(Text, { key: i, color: x.c, bold: x.b, dimColor: x.d, backgroundColor: x.bg }, x.t))),
  );
}

export default function App({ start }) {
  const { exit } = useApp();
  const { cols, rows } = useSize();
  const engine = useMemo(() => findEngine(), []);

  const [cwd, setCwd] = useState(start);
  const [prev, setPrev] = useState(start);
  const [entries, setEntries] = useState([]);
  const [cursor, setCursor] = useState(0);
  const [project, setProject] = useState(null);

  const [output, setOutput] = useState({ title: "Welcome", lines: welcome(engine) });
  const [scroll, setScroll] = useState(0);
  const [focus, setFocus] = useState("files");
  const [input, setInput] = useState("");
  const [history, setHistory] = useState([]);
  const [hist, setHist] = useState(-1);
  const [busy, setBusy] = useState(null);
  const [tick, setTick] = useState(0);
  const [note, setNote] = useState("");
  // The diagram's pulse: a frame counter, running while an animated result
  // is on screen and motion is on (the `still` command turns it off).
  const [frame, setFrame] = useState(0);
  const [still, setStill] = useState(false);
  // The map's view: zoom, the point at the centre, the chosen part (by id) and
  // whether test code is shown.
  const fresh = { zoom: 1, cx: 0.5, cy: 0.5, focusId: null, tests: false };
  const [mapView, setMapView] = useState(fresh);
  // The map fills the screen while it is open; `finding` is the "/" find line.
  const [full, setFull] = useState(false);
  const [finding, setFinding] = useState(null);
  const cache = useRef(new Map());

  // The folder: its entries and whether it is a project.
  useEffect(() => {
    const res = list(cwd);
    const rows = res.entries ?? [];
    setEntries(path.dirname(cwd) !== cwd ? [{ name: "..", dir: true, up: true }, ...rows] : rows);
    setCursor(0);
    setNote(res.error ?? "");
    setProject(null);
    const t = setTimeout(() => setProject(detect(cwd)), 10);
    return () => clearTimeout(t);
  }, [cwd]);

  useEffect(() => {
    if (!busy) return undefined;
    const t = setInterval(() => setTick((x) => x + 1), 90);
    return () => clearInterval(t);
  }, [busy]);

  /** Shows a result: fixed `lines`, or `make(frame, width)` for one drawn to fit and animated. */
  const show = useCallback((title, lines, make, kind) => {
    setOutput({ title, lines, make, kind });
    setScroll(0);
  }, []);

  useEffect(() => {
    if (!output.make || busy || still) return undefined;
    const t = setInterval(() => setFrame((f) => f + 1), 140);
    return () => clearInterval(t);
  }, [output, busy, still]);

  const go = useCallback(
    (target) => {
      let next = target.trim();
      if (next === "" || next === "~") next = os.homedir();
      else if (next === "-") next = prev;
      else if (next.startsWith("~/") || next.startsWith("~\\")) next = path.join(os.homedir(), next.slice(2));
      const full = path.resolve(cwd, next);
      if (!fs.existsSync(full) || !fs.statSync(full).isDirectory()) {
        show("cd", R.failure({ error: `No folder called ${target}.`, hint: "Press Tab to complete a folder name, or use the browser on the left." }));
        return;
      }
      setPrev(cwd);
      setCwd(full);
    },
    [cwd, prev, show],
  );

  /** Runs the engine with `args` in this folder and shows the result. */
  const ask = useCallback(
    async (title, args, render) => {
      if (engine.error) {
        show(title, R.failure({ error: "The Cartograph engine was not found.", hint: engine.error }));
        return;
      }
      const key = `${cwd}|${args.join(" ")}`;
      let res = cache.current.get(key);
      if (!res) {
        setBusy({ title, started: Date.now() });
        res = await run(engine.path, args, cwd);
        setBusy(null);
        if (res.ok) cache.current.set(key, res);
      }
      if (!res.ok) return show(title, R.failure(res));
      const out = render(res.json, res.ms);
      if (typeof out === "function") show(title, [], out);
      else show(title, out);
    },
    [cwd, engine, show],
  );

  /**
   * `map [name]`: the whole project's map, optionally on one part. In the
   * browser, served from this computer (mapserver.js); `tmap` draws it here.
   */
  const openMap = useCallback(
    async (name, inTerminal = false) => {
      const helper = findScene();
      if (helper.error) return show("Map", R.failure({ error: "The map helper was not found.", hint: helper.error }));
      const key = `${cwd}|scene`;
      let res = cache.current.get(key);
      if (!res) {
        setBusy({ title: "Map", started: Date.now() });
        res = await runScene(helper.path, cwd);
        setBusy(null);
        if (res.ok) cache.current.set(key, res);
      }
      if (!res.ok) return show("Map", R.failure(res));
      const json = res.json;
      let focusId = null;
      let view = { ...fresh };
      if (name) {
        const every = prepare(json, true);
        const found = findPart(every, name);
        if (found < 0) return show("Map", R.failure({ error: `No part named ${name} is on the map.`, hint: "Names are as written in the code. Type m on its own to see the map and its most connected parts." }));
        const n = every.nodes[found];
        focusId = n.id;
        if (!inTerminal) return browse(json, n.label);
        // Frame the part and everything linked to it, on the map it belongs to.
        const prep = prepare(json, n.test);
        const i = prep.nodes.findIndex((x) => x.id === n.id);
        const group = [i, ...prep.near[i]].map((k) => prep.nodes[k]);
        const us = group.map((x) => x.u);
        const vs = group.map((x) => x.v);
        const [u0, u1, v0, v1] = [Math.min(...us), Math.max(...us), Math.min(...vs), Math.max(...vs)];
        const zoom = Math.min(8, Math.max(1, 0.9 / Math.max(u1 - u0, v1 - v0, 0.05)));
        view = zoom === 1 ? { ...view, focusId, tests: n.test } : { focusId, tests: n.test, zoom, cx: (u0 + u1) / 2, cy: (v0 + v1) / 2 };
      }
      if (!inTerminal) return browse(json, null);
      if (testShare(json).total === 0) {
        return show("Map", R.failure({ error: `Nothing to map in ${json.payload.repository}: no parts with proven links.`, hint: "Cartograph reads TypeScript and Python; code in other languages is not mapped." }));
      }
      if (!name && testShare(json).mostly) view = { ...view, tests: true };
      setMapView(view);
      // Drawn to the pane's size on every frame; the structure is built once per filter.
      const built = new Map();
      const make = (frame, width, height, v) => {
        const tests = v.tests;
        if (!built.has(tests)) built.set(tests, prepare(json, tests));
        const prep = built.get(tests);
        const focus = v.focusId === null ? -1 : prep.nodes.findIndex((x) => x.id === v.focusId);
        const view2 = { zoom: v.zoom, cx: v.cx, cy: v.cy, focus };
        return [...drawMap(prep, width, Math.max(6, height - 3), frame, view2), ...legend(prep, view2, tests, v.full)];
      };
      show(`Map of ${json.payload.repository}`, [], make, "map");
      setFull(true);
      setFinding(null);
    },
    [cwd, show],
  );

  /** Serves the map on 127.0.0.1, opens the browser, and says where it is. */
  const browse = useCallback(
    async (json, name) => {
      const share = testShare(json);
      if (share.total === 0) {
        return show("Map", R.failure({
          error: `Nothing to map in ${json.payload.repository}: Cartograph found no parts with proven links here.`,
          hint: "It reads TypeScript and Python. Code in other languages (Rust, Go, Java…) is not mapped. Try a folder with a web front end or a Python back end.",
        }));
      }
      let url;
      try {
        url = await serveMap(toMapData(json, cwd));
      } catch (e) {
        return show("Map", R.failure({ error: "The map could not be served on this computer.", hint: String(e.message || e) }));
      }
      const page = name ? `${url}/?focus=${encodeURIComponent(name)}` : `${url}/`;
      const opened = openBrowser(page);
      const s = (t, st = {}) => ({ t, ...st });
      show(`Map of ${json.payload.repository}`, [
        ...R.section(R.PINK, "MAP, IN YOUR BROWSER", [
          [s(opened ? "Opened in your browser:" : "Open this in your browser:", { d: true })],
          [s(page, { c: R.PINK, b: true })],
          [s("")],
          [s(`${json.payload.scene.nodes.length.toLocaleString("en-GB")} parts and ${json.payload.scene.edges.length.toLocaleString("en-GB")} proven links`, { c: R.LIGHT }), s(name ? `, with ${name} chosen.` : ".", { d: true })],
          ...(share.mostly
            ? [[s(`${share.tests} of the ${share.total} parts are in test code, so the map shows tests. Cartograph reads TypeScript and Python; other languages are not on it.`, { c: R.GOLD })]]
            : []),
          [s("The parts stand in floors: screens, API, server code, tables. Drag to turn, scroll to zoom, click a dot to follow its links, / to find a part.", { d: true })],
        ]),
        [s("")],
        ...R.section(R.KHAKI, "ON THIS COMPUTER ONLY", [
          [s("The page is served from 127.0.0.1, so nothing else on the network can reach it, and it loads nothing from the internet.", { d: true })],
          [s("It stays up while this interface runs. ", { d: true }), s("m", { c: R.PINK }), s(" again after ", { d: true }), s("cd", { c: R.PINK }), s(" shows another project at the same address (reload the page).", { d: true })],
          [s("tmap", { c: R.PINK }), s(" draws the map here in the terminal instead.", { d: true })],
        ]),
      ]);
    },
    [cwd, show],
  );

  const execute = useCallback(
    (raw) => {
      const line = raw.trim();
      if (!line) return;
      setHistory((hs) => [line, ...hs.filter((x) => x !== line)].slice(0, 50));
      setHist(-1);
      let [cmd, ...rest] = line.split(/\s+/);
      cmd = cmd.toLowerCase();
      if (cmd === "cartograph") {
        cmd = rest[0] && !rest[0].startsWith(".") && !rest[0].includes("/") ? rest.shift().toLowerCase() : "analyze";
      }
      const arg = rest.join(" ");
      switch (cmd) {
        case "cd":
          return go(arg);
        case "ls":
        case "dir":
          return show("ls", R.listing(cwd, (list(cwd).entries ?? [])));
        case "pwd":
          return show("pwd", [[{ t: cwd, c: R.LIGHT }]]);
        case "still":
        case "motion":
          setStill((v) => !v);
          return undefined;
        case "clear":
        case "cls":
          return show("", []);
        case "help":
        case "?":
          return show("Help", R.help());
        case "exit":
        case "quit":
        case "q":
          return exit();
        case "analyze":
        case "a":
          return ask("Analysis", [arg || "."], R.summary);
        case "trace":
        case "t":
          if (!arg) return show("trace", R.failure({ error: "Trace what?", hint: "Give a function or class name, for example: trace loadOrders" }));
          return ask(`Trace ${arg}`, ["trace", arg, "--path", "."], traceView);
        case "blast":
        case "b":
        case "impact":
          if (!arg) return show("blast", R.failure({ error: "Impact of changing what?", hint: "Give a name, for example: blast Order" }));
          return ask(`Impact of ${arg}`, ["blast", arg, "--path", "."], R.blast);
        case "map":
        case "m":
          return openMap(arg);
        case "tmap":
          return openMap(arg, true);
        case "gaps":
        case "g":
        case "match":
          return ask("Gaps", ["match", "."], R.gaps);
        default:
          return show(line, R.failure({ error: `Unknown command: ${cmd}`, hint: "Type help to see what you can do." }));
      }
    },
    [ask, cwd, exit, go, openMap, show],
  );

  // ── Layout ──────────────────────────────────────────────────────────
  // Header, path, actions and the prompt's three rows; one row spare at the bottom.
  const mainH = Math.max(8, rows - 7);
  const filesW = Math.max(26, Math.min(40, Math.floor(cols * 0.3)));
  const outW = Math.max(30, cols - filesW - 1);
  const listH = mainH - 2;
  const outH = mainH - 3;
  const top = Math.min(Math.max(0, cursor - Math.floor(listH / 2)), Math.max(0, entries.length - listH));
  const fullMap = full && output.kind === "map" && !busy;
  const lines = fullMap ? [] : output.make ? output.make(frame, Math.max(20, outW - 4), outH, mapView) : output.lines;
  const maxScroll = Math.max(0, lines.length - outH);

  useInput((ch, key) => {
    if (key.ctrl && ch === "c") return exit();
    if (key.tab && focus !== "prompt") return setFocus(focus === "files" ? "output" : "prompt");
    if (key.pageDown) return setScroll((x) => Math.min(maxScroll, x + outH - 1));
    if (key.pageUp) return setScroll((x) => Math.max(0, x - outH + 1));
    if (busy) return;

    const mapKeys = () => {
      const step = 0.12 / mapView.zoom;
      const move = (dx, dy) => setMapView((v) => ({ ...v, cx: Math.min(1, Math.max(0, v.cx + dx)), cy: Math.min(1, Math.max(0, v.cy + dy)) }));
      if (key.leftArrow) return move(-step, 0), true;
      if (key.rightArrow) return move(step, 0), true;
      if (key.upArrow) return move(0, -step), true;
      if (key.downArrow) return move(0, step), true;
      if (ch === "+" || ch === "=") return setMapView((v) => ({ ...v, zoom: Math.min(12, v.zoom * 1.5) })), true;
      if (ch === "-" || ch === "_") return setMapView((v) => (v.zoom / 1.5 <= 1 ? { ...v, zoom: 1, cx: 0.5, cy: 0.5 } : { ...v, zoom: v.zoom / 1.5 })), true;
      if (ch === "0") return setMapView((v) => ({ ...fresh, tests: v.tests })), true;
      if (ch === "t" || ch === "h") return setMapView((v) => ({ ...v, tests: !v.tests, focusId: null })), true;
      return false;
    };

    if (fullMap) {
      if (finding !== null) {
        if (key.escape) return setFinding(null);
        if (key.return) {
          const name = finding.trim();
          setFinding(null);
          if (name) openMap(name, true);
          return;
        }
        if (key.backspace || key.delete) return setFinding((v) => v.slice(0, -1));
        if (ch && !key.ctrl && !key.meta) setFinding((v) => v + ch);
        return;
      }
      if (key.escape || ch === "q") {
        setFull(false);
        setFocus("output");
        return;
      }
      if (ch === "/") return setFinding("");
      if (ch === "c") return setMapView((v) => ({ ...v, focusId: null }));
      mapKeys();
      return;
    }

    if (focus === "prompt") {
      if (key.escape) {
        setFocus("files");
        return;
      }
      if (key.return) {
        const v = input;
        setInput("");
        execute(v);
        return;
      }
      if (key.backspace || key.delete) return setInput((v) => v.slice(0, -1));
      if (key.upArrow) {
        const i = Math.min(history.length - 1, hist + 1);
        if (i >= 0) {
          setHist(i);
          setInput(history[i]);
        }
        return;
      }
      if (key.downArrow) {
        const i = hist - 1;
        setHist(Math.max(-1, i));
        setInput(i >= 0 ? history[i] : "");
        return;
      }
      if (key.tab) {
        const m = /^(cd\s+)(.*)$/i.exec(input);
        if (m) {
          const c = complete(cwd, m[2]);
          if (c?.value) setInput(m[1] + c.value);
          else if (c?.many) show("Folders", c.many.map((name) => [{ t: `${name}/`, c: R.PINK }]));
        } else {
          setFocus("files");
        }
        return;
      }
      if (ch && !key.ctrl && !key.meta) setInput((v) => v + ch);
      return;
    }

    if (focus === "output" && output.kind === "map") {
      if (key.escape) return setFocus("files");
      if (ch === "f" || key.return) return setFull(true);
      if (mapKeys()) return;
    }
    if (focus === "output") {
      if (key.escape) return setFocus("files");
      if (key.upArrow) return setScroll((x) => Math.max(0, x - 1));
      if (key.downArrow) return setScroll((x) => Math.min(maxScroll, x + 1));
    }

    // Folders (and shortcuts from the output pane).
    if (focus === "files") {
      if (key.upArrow) return setCursor((c) => Math.max(0, c - 1));
      if (key.downArrow) return setCursor((c) => Math.min(entries.length - 1, c + 1));
      if (key.return || key.rightArrow) {
        const e = entries[cursor];
        if (e?.dir) go(e.up ? ".." : e.name);
        return;
      }
      if (key.leftArrow || key.backspace || key.delete) return go("..");
    }
    if (ch === ":" || ch === "/") return setFocus("prompt");
    // Typing anywhere goes to the prompt, as in a terminal. The short
    // commands (a, t <name>, b <name>, g, q) are typed there and run on Enter,
    // so a word that starts with one of those letters is never taken for it.
    if (ch && ch >= " " && !key.ctrl && !key.meta) {
      setInput((v) => v + ch);
      setFocus("prompt");
    }
  });

  // ── Panes ───────────────────────────────────────────────────────────
  const header = h(
    Box,
    { justifyContent: "space-between", width: cols },
    h(Text, null, h(Text, { color: R.PINK, bold: true }, " ◈ CARTOGRAPH "), h(Text, { dimColor: true }, ` v${VERSION}  terminal UI demo`)),
    h(Text, { dimColor: true }, "? help  q quit "),
  );

  const ts = project?.typescript ?? 0;
  const py = project?.python ?? 0;
  const badge = !project
    ? h(Text, { dimColor: true }, "checking…")
    : ts + py > 0
      ? h(
          Text,
          null,
          h(Text, { color: R.GREEN }, "● "),
          h(Text, null, [ts ? `TypeScript ${ts.toLocaleString("en-GB")}` : null, py ? `Python ${py.toLocaleString("en-GB")}` : null].filter(Boolean).join(" · ") + (project.capped ? "+" : "")),
          h(Text, { dimColor: true }, "  type "),
          h(Text, { color: R.PINK }, "a"),
          h(Text, { dimColor: true }, " to analyze"),
        )
      : h(Text, { dimColor: true }, "○ no TypeScript or Python files here");
  const where = h(
    Box,
    { justifyContent: "space-between", width: cols },
    h(Text, { wrap: "truncate-start" }, h(Text, { color: R.LIGHT }, ` ${cwd}`)),
    h(Box, { flexShrink: 0, marginLeft: 2 }, badge, h(Text, null, " ")),
  );

  const filesPane = h(
    Box,
    { flexDirection: "column", width: filesW, height: mainH, borderStyle: "round", borderColor: focus === "files" ? R.PINK : "gray", paddingX: 1 },
    ...entries.slice(top, top + listH).map((e, i) => {
      const at = top + i === cursor;
      const label = e.up ? ".. (up)" : e.dir ? `${e.name}/` : e.name;
      return h(
        Text,
        { key: e.name + i, wrap: "truncate", inverse: at && focus === "files", color: e.dir ? R.PINK : e.lang ? R.LIGHT : undefined, dimColor: !e.dir && !e.lang },
        `${at ? "›" : " "} ${label}`,
      );
    }),
    entries.length === 0 ? h(Text, { dimColor: true }, note || "(empty)") : null,
  );

  const spinner = busy ? `${SPIN[tick % SPIN.length]} ${busy.title}…  ${((Date.now() - busy.started) / 1000).toFixed(1)} s` : null;
  const visible = lines.slice(scroll, scroll + outH);
  const outPane = h(
    Box,
    { flexDirection: "column", width: outW, height: mainH, borderStyle: "round", borderColor: focus === "output" ? R.PINK : "gray", paddingX: 1 },
    h(
      Box,
      { justifyContent: "space-between" },
      h(Box, { flexShrink: 1, flexGrow: 1 }, h(Text, { color: R.PINK, bold: true, wrap: "truncate" }, busy ? spinner : output.title || " ")),
      h(Box, { flexShrink: 0, marginLeft: 1 }, h(Text, { dimColor: true }, lines.length > outH ? `${scroll + 1}-${Math.min(lines.length, scroll + outH)} of ${lines.length}` : "")),
    ),
    ...(busy ? [h(Text, { key: "b", dimColor: true }, "Reading every file on this computer. Nothing is uploaded.")] : visible.map((segs, i) => h(Line, { key: i, segs }))),
  );

  const actions = h(
    Text,
    { wrap: "truncate" },
    ...[
      ["a", "analyze"],
      ["t <name>", "trace"],
      ["b <name>", "impact"],
      ["g", "gaps"],
      ["m", "map"],
      ["Esc", "folders"],
      ["Tab", "switch pane"],
      ["PgUp/PgDn", "scroll"],
    ].flatMap(([k, v]) => [h(Text, { key: k, color: R.PINK }, ` ${k} `), h(Text, { key: `${k}v`, dimColor: true }, `${v}  `)]),
  );

  const cursorBlock = focus === "prompt" ? h(Text, { inverse: true }, " ") : null;
  const prompt = h(
    Box,
    { width: cols, borderStyle: "round", borderColor: focus === "prompt" ? R.PINK : "gray", paddingX: 1 },
    h(Text, { color: R.PINK, bold: true }, "❯ "),
    input || focus === "prompt" ? h(Text, null, input) : h(Text, { dimColor: true }, "just type: cd api · a to analyze · m for the map (in your browser) · t loadOrders · help"),
    cursorBlock,
  );

  if (fullMap) {
    const mapLines = output.make(frame, cols, rows - 1, { ...mapView, full: true });
    const title = h(
      Box,
      { width: cols, justifyContent: "space-between" },
      h(Text, { wrap: "truncate" }, h(Text, { color: R.PINK, bold: true }, ` ${output.title}`), h(Text, { dimColor: true }, `   ${cwd}`)),
      h(Box, { flexShrink: 0, marginLeft: 2 }, h(Text, { dimColor: true }, "Esc back  ")),
    );
    const body = finding === null
      ? mapLines
      : [...mapLines.slice(0, -1), [{ t: " find: ", c: R.PINK, b: true }, { t: finding }, { t: " ", bg: R.LIGHT }, { t: "   Enter to show it with its links, Esc to cancel", d: true }]];
    return h(Box, { flexDirection: "column", width: cols, height: rows }, title, ...body.map((segs, i) => h(Line, { key: i, segs })));
  }

  return h(Box, { flexDirection: "column", width: cols, height: rows - 1 }, header, where, h(Box, null, filesPane, outPane), actions, prompt);
}

function welcome(engine) {
  const s = (t, st = {}) => ({ t, ...st });
  const lines = [
    [s("Map your codebase. Prove every link.", { c: R.LIGHT, b: true })],
    [s("")],
    [s("Go to a project folder, then ask Cartograph about it.", { d: true })],
    [s("")],
    [s("  1  ", { c: R.PINK }), s("Browse with the arrow keys, or type "), s("cd <folder>", { c: R.PINK })],
    [s("  2  ", { c: R.PINK }), s("Type "), s("a", { c: R.PINK }), s(" and Enter to analyze the folder you are in")],
    [s("  3  ", { c: R.PINK }), s("Follow a function with "), s("trace <name>", { c: R.PINK }), s(", or see what depends on it with "), s("blast <name>", { c: R.PINK })],
    [s("")],
    [s("Everything runs on this computer. Type "), s("help", { c: R.PINK }), s(" for all commands.")],
  ];
  if (engine.error) {
    lines.push([s("")], [s("✗ The Cartograph engine was not found.", { c: R.RED })], [s(engine.error, { d: true })]);
  } else {
    lines.push([s("")], [s(`Engine: ${engine.path}`, { d: true })]);
  }
  return lines;
}

/**
 * A trace as the screen shows it: the diagram, drawn to the pane's width
 * with its pulse at `frame`, then the step-by-step tree with each proof.
 */
function traceView(json) {
  const text = R.trace(json);
  return (frame, width) => {
    const d = traceDiagram(json, width, frame);
    const lines = [...d.lines];
    if (d.shown < d.total) {
      lines.push([{ t: `The diagram shows ${d.shown} of ${d.total} routes; the list below has all of them.`, d: true }]);
    }
    lines.push([{ t: "" }], [{ t: "▌ ", c: R.PINK }, { t: "STEP BY STEP, WITH PROOF", c: R.PINK, b: true }], ...text);
    return lines;
  };
}
