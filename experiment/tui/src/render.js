// Turns the engine's JSON into lines for the output pane. DEMO.
//
// A line is an array of segments `{ t, c?, b?, d? }` (text, colour, bold,
// dim). Every number and name comes from the JSON; the words around them are
// the interface's.
//
// Each section has its own colour: a heading in it, and a bar of it down the
// section's left edge, so the eye can tell what was found, connected and not
// proven at a glance. The colours mean the same thing on every screen.

export const PINK = "#cd8dbd";
export const LIGHT = "#eddfee";
export const KHAKI = "#b7b39c";
export const GOLD = "#f2dc7d";
export const RED = "#f0a3a3";
export const GREEN = "#b9cfa6";
export const LAVENDER = "#b9a7e8";
export const SKY = "#8fc1e3";
export const ORANGE = "#f2b48d";

/** What each section's colour stands for. */
const C = {
  found: GOLD, // what is in the code
  connected: GREEN, // proven links
  unproven: RED, // what could not be proven
  hubs: LAVENDER, // most depended on
  hint: PINK, // what to type next
};

/** A connection's colour by kind, used for verbs and the parts they lead to. */
const EDGE = { "http-call": PINK, "orm-access": SKY, queries: GOLD, call: KHAKI };
/** A part's colour by kind. */
const NODE = { table: GOLD, class: LAVENDER, function: LIGHT, method: LIGHT, route: ORANGE };
/** Distance from a changed part: the nearest is the warmest. */
const DEPTH = [RED, ORANGE, GOLD, KHAKI];
/** The reasons a connection was not proven. */
const STATUS = {
  ambiguous: { label: "Several possible endpoints", c: GOLD },
  "no-match": { label: "No matching endpoint in the code", c: RED },
  unsupported: { label: "Address can't be read from the code", c: ORANGE },
};

const n = (v) => Number(v ?? 0).toLocaleString("en-GB");
const s = (t, style = {}) => ({ t: String(t), ...style });
/** discovery.rs `SKIP_RULE`, word for word; test/summary.js fails if they drift apart. */
export const SKIP_RULE =
  "such a directory is read only when __init__.py, or a TypeScript file that is not a declaration and has no compiled JavaScript of the same name beside it, sits directly inside it, and no pip *.dist-info directory does";
const blank = () => [s("")];
const pad = (t, w) => {
  const str = String(t);
  return str.length >= w ? str : " ".repeat(w - str.length) + str;
};
const padEnd = (t, w) => {
  const str = String(t);
  return str.length >= w ? str : str + " ".repeat(w - str.length);
};
/** A column: cut to `w - 2` characters with an ellipsis, then padded, so columns never touch. */
const cell = (t, w) => {
  const str = String(t);
  return str.length > w - 2 ? `${str.slice(0, w - 3)}…  ` : padEnd(str, w);
};
const at = (node) => (node?.file ? `${node.file}${node.line ? `:${node.line}` : ""}` : "");

/** A section: a heading and rows, all carrying the section's colour bar. */
export function section(color, title, rows) {
  const bar = s("▌ ", { c: color });
  return [[bar, s(title.toUpperCase(), { c: color, b: true })], ...rows.map((r) => [bar, ...r])];
}

const VERB = {
  "http-call": "sends a web request to",
  "orm-access": "reads or writes data through",
  queries: "is stored in the table",
  call: "calls",
  import: "imports",
  inherits: "builds on",
  implements: "implements",
  references: "refers to",
};
const INCOMING = {
  "http-call": "sends it a web request",
  "orm-access": "reads or writes its data",
  queries: "is stored in it",
  call: "calls it",
};

/** The summary: what was read, found, connected and not proven. */
export function summary(json, ms) {
  const sm = json.summary ?? {};
  const langs = json.languages ?? {};
  const lines = [];
  const langText = [
    langs.typescript ? `TypeScript ${n(langs.typescript)}` : null,
    langs.tsx ? `TSX ${n(langs.tsx)}` : null,
    langs.python ? `Python ${n(langs.python)}` : null,
  ]
    .filter(Boolean)
    .join(", ");
  lines.push([s(json.repository?.name ?? "project", { c: LIGHT, b: true }), s(`   ${n(sm.files)} files read`, { d: true }), s(langText ? `  (${langText})` : "", { d: true }), s(`   ${(ms / 1000).toFixed(1)} s`, { d: true })]);
  // Named, as the summary command names them, so "files read" never implies the whole tree was (#123).
  // The paths lead, so a narrow terminal that cuts the row still shows a name.
  const skipped = json.repository?.skipped_directories ?? [];
  if (skipped.length > 0) {
    const shown = skipped.slice(0, 5).join(", ") + (skipped.length > 5 ? `, and ${n(skipped.length - 5)} more` : "");
    const noun = skipped.length === 1 ? "folder" : "folders";
    lines.push([s(`not read: ${shown} (${n(skipped.length)} ${noun} named build, dist, coverage or target; ${SKIP_RULE})`, { d: true })]);
  }
  lines.push(blank());

  lines.push(
    ...section(C.found, "Found in the code", [
      [s(pad(n(sm.routes_observed), 7), { c: C.found, b: true }), s("  API routes"), s(pad(n(sm.http_observed), 10), { c: C.found, b: true }), s("  web requests")],
      [s(pad(n(sm.orm_models), 7), { c: C.found, b: true }), s("  data models"), s(pad(n(sm.tables_resolved), 9), { c: C.found, b: true }), s("  database tables")],
    ]),
  );
  lines.push(blank());

  const cross = sm.cross_language_edges ?? 0;
  lines.push(
    ...section(C.connected, "Connected, with proof", [
      [s(pad(n(sm.edges), 7), { c: C.connected, b: true }), s("  proven links between "), s(n(sm.nodes), { b: true }), s(" parts of the code")],
      [
        s("         "),
        s(n(sm.http_call_edges), { c: EDGE["http-call"] }),
        s(" web requests to their handlers  ·  ", { d: true }),
        s(n(sm.orm_edges), { c: EDGE["orm-access"] }),
        s(" data uses  ·  ", { d: true }),
        s(n(sm.client_call_edges), { c: EDGE.call }),
        s(" calls", { d: true }),
      ],
      [s("         "), s(cross > 0 ? `${n(cross)} of them cross from one language to another` : "none cross from one language to another", { c: cross > 0 ? C.connected : KHAKI })],
    ]),
  );
  lines.push(blank());

  const refused = (sm.ambiguous ?? 0) + (sm.no_match ?? 0) + (sm.unsupported ?? 0);
  const unproven = [
    [s(pad(n(refused), 7), { c: C.unproven, b: true }), s("  connections Cartograph saw but could not prove  "), s("→ gaps", { c: C.hint })],
    [
      s("         "),
      s(n(sm.ambiguous), { c: STATUS.ambiguous.c }),
      s(" several possible  ·  ", { d: true }),
      s(n(sm.no_match), { c: STATUS["no-match"].c }),
      s(" no matching route  ·  ", { d: true }),
      s(n(sm.unsupported), { c: STATUS.unsupported.c }),
      s(" address unreadable", { d: true }),
    ],
  ];
  if ((sm.diagnostics ?? 0) > 0) {
    const whole = sm.files_failed ? `, and ${n(sm.files_failed)} files not at all` : "; every analysed file was read";
    unproven.push([s("         "), s(`${n(sm.diagnostics)} small parts of files could not be read${whole}`, { d: true })]);
  }
  lines.push(...section(C.unproven, "Not proven", unproven));
  lines.push(blank());

  // The most depended-on parts, from the graph's own edges.
  const incoming = new Map();
  for (const e of json.edges ?? []) incoming.set(e.target, (incoming.get(e.target) ?? 0) + 1);
  const byId = new Map((json.nodes ?? []).map((x) => [x.id, x]));
  const hubs = [...incoming.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6);
  if (hubs.length > 0) {
    lines.push(
      ...section(
        C.hubs,
        "Most depended on",
        hubs.map(([id, count]) => {
          const node = byId.get(id);
          return [s(cell(node?.name ?? id, 34), { c: NODE[node?.kind] ?? LIGHT }), s(cell(node?.kind ?? "", 10), { d: true }), s(pad(n(count), 5), { c: C.hubs, b: true }), s(" depend on it", { d: true })];
        }),
      ),
    );
    lines.push(blank());
    const first = byId.get(hubs[0][0])?.name;
    lines.push([s("Try  ", { d: true }), s(`b ${first}`, { c: C.hint }), s("   ", { d: true }), s("t <name>", { c: C.hint }), s("   ", { d: true }), s("g", { c: C.hint })]);
  }
  return lines;
}

/** A trace: the tree of where one symbol leads, each step in its kind's colour. */
export function trace(json) {
  const r = json.result ?? {};
  const lines = [];
  lines.push([s(r.from?.name ?? r.symbol, { c: NODE[r.from?.kind] ?? LIGHT, b: true }), s(`  ${r.from?.kind ?? ""}  `, { d: true }), s(at(r.from), { d: true })]);
  const walk = (steps, prefix) => {
    steps.forEach((step, i) => {
      const last = i === steps.length - 1;
      const kind = step.edge?.kind;
      const color = EDGE[kind] ?? KHAKI;
      lines.push([
        s(prefix + (last ? "└─ " : "├─ "), { c: color }),
        s(VERB[kind] ?? kind, { c: color, b: true }),
        s(" ▸ ", { c: color }),
        s(step.to?.name ?? "?", { c: NODE[step.to?.kind] ?? LIGHT, b: true }),
        s(`  ${step.to?.kind ?? ""}  `, { d: true }),
        s(at(step.to), { d: true }),
      ]);
      const cont = prefix + (last ? "   " : "│  ");
      if (step.edge?.evidence) lines.push([s(cont, { c: color }), s("   proof: ", { c: color }), s(step.edge.evidence, { d: true })]);
      if (step.stop && step.stop !== "chain-end") lines.push([s(cont + "   ", { d: true }), s(`stops here (${step.stop})`, { c: KHAKI })]);
      if (step.next?.length) walk(step.next, cont);
    });
  };
  walk(r.steps ?? [], "");
  lines.push(blank());
  if ((r.steps ?? []).length === 0) {
    lines.push([s("Nothing leads out of this part that Cartograph could prove.", { c: KHAKI })]);
  } else {
    lines.push(r.reaches_table ? [s("✓ ", { c: GREEN, b: true }), s("reaches a database table", { c: GREEN })] : [s("○ ", { c: KHAKI }), s("does not reach a database table in what was proven", { c: KHAKI })]);
  }
  lines.push(blank());
  lines.push([s("Key  ", { d: true }), ...Object.entries({ "web request": EDGE["http-call"], "data use": EDGE["orm-access"], "stored in table": EDGE.queries, call: EDGE.call }).flatMap(([label, c]) => [s("■ ", { c }), s(`${label}   `, { d: true })])]);
  if (r.refusals?.length) {
    lines.push(blank());
    lines.push(...section(C.unproven, "Nearby gaps", r.refusals.map((f) => [s(f.observation ?? "", { c: LIGHT }), s(`  ${f.status}  ${f.file}:${f.line}`, { d: true })])));
  }
  return lines;
}

/** A blast radius: everything that depends on one symbol, warmest nearest. */
export function blast(json) {
  const r = json.result ?? {};
  const reached = [...(r.reached ?? [])].sort((a, b) => a.depth - b.depth || a.node.name.localeCompare(b.node.name));
  const edges = new Map((json.edges ?? []).map((e) => [e.id, e]));
  const lines = [];
  lines.push([s("If you change ", { d: true }), s(r.target?.name ?? "?", { c: NODE[r.target?.kind] ?? LIGHT, b: true }), s(`  ${r.target?.kind ?? ""}`, { d: true })]);
  lines.push(blank());
  if (reached.length === 0) {
    lines.push([s("Nothing proven depends on it.", { c: KHAKI })]);
    return lines;
  }
  const maxDepth = reached.reduce((m, x) => Math.max(m, x.depth), 0);
  lines.push([s(n(reached.length), { c: DEPTH[0], b: true }), s(` part${reached.length === 1 ? "" : "s"} of the code depend on it`), s(maxDepth > 1 ? `, up to ${maxDepth} steps away` : ", directly", { d: true })]);
  lines.push(blank());
  const depths = [...new Set(reached.map((x) => x.depth))];
  for (const depth of depths) {
    const color = DEPTH[Math.min(depth - 1, DEPTH.length - 1)];
    const group = reached.filter((x) => x.depth === depth);
    lines.push(
      ...section(
        color,
        `${depth === 1 ? "Directly" : `${depth} steps away`}  ${n(group.length)}`,
        group.map((x) => {
          const via = edges.get(x.via);
          return [s(cell(x.node.name, 34), { c: NODE[x.node.kind] ?? LIGHT }), s(cell(INCOMING[via?.kind] ?? "", 27), { c: EDGE[via?.kind] ?? KHAKI }), s(at(x.node), { d: true })];
        }),
      ),
    );
    lines.push(blank());
  }
  lines.push([s("Only proven links count; anything under ", { d: true }), s("gaps", { c: C.hint }), s(" could add more.", { d: true })]);
  return lines;
}

/** The gaps: what Cartograph saw but could not prove, by reason. */
export function gaps(json) {
  const all = json.matches ?? [];
  const lines = [];
  const proven = all.filter((m) => m.status === "exact" || m.status === "strong").length;
  lines.push([s(n(all.length), { b: true }), s(" web requests seen in the code;  "), s(n(proven), { c: GREEN, b: true }), s(" proven,  "), s(n(all.length - proven), { c: RED, b: true }), s(" not proven")]);
  lines.push(blank());
  for (const status of ["ambiguous", "no-match", "unsupported"]) {
    const group = all.filter((m) => m.status === status);
    if (group.length === 0) continue;
    const { label, c } = STATUS[status];
    const rows = group.slice(0, 40).map((m) => [s(cell(m.client_route, 46), { c: LIGHT }), s(`${m.client_file}:${m.client_line}`, { d: true }), s(m.unsupported_reason ? `  ${m.unsupported_reason}` : "", { c })]);
    if (group.length > 40) rows.push([s(`… and ${n(group.length - 40)} more`, { d: true })]);
    lines.push(...section(c, `${label}  ${n(group.length)}`, rows));
    lines.push(blank());
  }
  if (all.length === proven) lines.push([s("✓ ", { c: GREEN, b: true }), s("Every web request Cartograph saw, it could prove.", { c: GREEN })]);
  return lines;
}

/** An engine error, with its hint and any candidates. */
export function failure(res) {
  const lines = [[s("✗ ", { c: RED, b: true }), s(res.error ?? "Something went wrong.", { c: RED })]];
  if (res.hint) lines.push([s("  "), s(res.hint, { d: true })]);
  if (Array.isArray(res.candidates) && res.candidates.length) {
    lines.push(blank());
    lines.push(...section(PINK, "Did you mean", res.candidates.slice(0, 12).map((c) => [s(typeof c === "string" ? c : c.name ?? JSON.stringify(c), { c: LIGHT })])));
  }
  return lines;
}

/** `ls`: the folder's entries. */
export function listing(dir, entries) {
  const lines = [[s(dir, { d: true })], blank()];
  for (const e of entries.slice(0, 400)) lines.push([s(e.dir ? `${e.name}/` : e.name, { c: e.dir ? PINK : e.lang ? LIGHT : undefined, d: !e.dir && !e.lang })]);
  return lines;
}

export function help() {
  const row = (k, v) => [s(padEnd(k, 22), { c: LIGHT, b: true }), s(v, { d: true })];
  return [
    ...section(SKY, "Move around", [
      row("↑ ↓  Enter  ←", "browse folders in the left pane"),
      row("cd <folder>", "go to a folder (Tab completes)"),
      row("ls   pwd", "list or show this folder"),
    ]),
    blank(),
    ...section(GREEN, "Ask Cartograph", [
      row("analyze   or   a", "map this folder: what it found and connected"),
      row("trace <name>  or  t", "a diagram of where a function leads, with each proof"),
      row("blast <name>  or  b", "see everything that depends on something"),
      row("gaps   or   g", "connections it saw but could not prove"),
      row("map   or   m", "the whole project as a map, in your browser (m <name> picks a part)"),
      row("tmap", "the same map drawn here in the terminal"),
    ]),
    blank(),
    ...section(GOLD, "Screen", [
      row("just type", "anything you type goes to the prompt"),
      row("Esc   Tab", "back to the folders; switch panes"),
      row("PgUp PgDn", "scroll the output"),
      row("still", "pause or resume the diagram's motion"),
      row("clear   help   q", "clear output, this help, quit"),
    ]),
  ];
}
