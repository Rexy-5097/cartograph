// Turns the engine's JSON into lines for the output pane. DEMO.
//
// A line is an array of segments `{ t, c?, b?, d? }` (text, colour, bold,
// dim). Every number and name comes from the JSON; the words around them are
// the interface's.

export const PINK = "#cd8dbd";
export const LIGHT = "#eddfee";
export const KHAKI = "#b7b39c";
export const GOLD = "#f2dc7d";
export const RED = "#f0a3a3";
export const GREEN = "#b9cfa6";

const n = (v) => Number(v ?? 0).toLocaleString("en-GB");
const s = (t, style = {}) => ({ t: String(t), ...style });
const blank = () => [s("")];
const head = (t) => [s(t.toUpperCase(), { c: PINK, b: true })];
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
  lines.push(blank());

  lines.push(head("Found in the code"));
  lines.push([s(pad(n(sm.routes_observed), 8), { c: GOLD, b: true }), s("  API routes"), s(pad(n(sm.http_observed), 10), { c: GOLD, b: true }), s("  web requests")]);
  lines.push([s(pad(n(sm.orm_models), 8), { c: GOLD, b: true }), s("  data models"), s(pad(n(sm.tables_resolved), 9), { c: GOLD, b: true }), s("  database tables")]);
  lines.push(blank());

  lines.push(head("Connected, with proof"));
  lines.push([s(pad(n(sm.edges), 8), { c: GREEN, b: true }), s("  proven links between "), s(n(sm.nodes), { b: true }), s(" parts of the code")]);
  lines.push([s("          "), s(`${n(sm.http_call_edges)} web requests to their handlers  ·  ${n(sm.orm_edges)} data uses  ·  ${n(sm.client_call_edges)} calls`, { d: true })]);
  const cross = sm.cross_language_edges ?? 0;
  lines.push([s("          "), s(cross > 0 ? `${n(cross)} of them cross from one language to another` : "none cross from one language to another", { c: cross > 0 ? GREEN : KHAKI })]);
  lines.push(blank());

  lines.push(head("Not proven"));
  const refused = (sm.ambiguous ?? 0) + (sm.no_match ?? 0) + (sm.unsupported ?? 0);
  lines.push([s(pad(n(refused), 8), { c: RED, b: true }), s("  connections Cartograph saw but could not prove  "), s("→ gaps", { c: PINK })]);
  lines.push([s("          "), s(`${n(sm.ambiguous)} several possible matches  ·  ${n(sm.no_match)} no matching route  ·  ${n(sm.unsupported)} address unreadable`, { d: true })]);
  if ((sm.diagnostics ?? 0) > 0) {
    const whole = sm.files_failed ? `, and ${n(sm.files_failed)} files not at all` : "; every file was read";
    lines.push([s("          "), s(`${n(sm.diagnostics)} small parts of files could not be read${whole}`, { d: true })]);
  }
  lines.push(blank());

  // The most depended-on parts, from the graph's own edges.
  const incoming = new Map();
  for (const e of json.edges ?? []) incoming.set(e.target, (incoming.get(e.target) ?? 0) + 1);
  const byId = new Map((json.nodes ?? []).map((x) => [x.id, x]));
  const hubs = [...incoming.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6);
  if (hubs.length > 0) {
    lines.push(head("Most depended on"));
    for (const [id, count] of hubs) {
      const node = byId.get(id);
      lines.push([s("  "), s(cell(node?.name ?? id, 34), { c: LIGHT }), s(cell(node?.kind ?? "", 10), { d: true }), s(pad(n(count), 5), { c: GOLD }), s(" depend on it", { d: true })]);
    }
    lines.push(blank());
    const first = byId.get(hubs[0][0])?.name;
    lines.push([s("Try  ", { d: true }), s(`blast ${first}`, { c: PINK }), s("   ", { d: true }), s(`trace <name>`, { c: PINK }), s("   ", { d: true }), s("gaps", { c: PINK })]);
  }
  return lines;
}

/** A trace: the tree of where one symbol leads. */
export function trace(json) {
  const r = json.result ?? {};
  const lines = [];
  lines.push([s(r.from?.name ?? r.symbol, { c: LIGHT, b: true }), s(`  ${r.from?.kind ?? ""}  `, { d: true }), s(at(r.from), { d: true })]);
  const walk = (steps, prefix) => {
    steps.forEach((step, i) => {
      const last = i === steps.length - 1;
      const branch = last ? "└─ " : "├─ ";
      const kind = step.edge?.kind;
      lines.push([s(prefix + branch, { d: true }), s(VERB[kind] ?? kind, { c: PINK }), s(" ▸ ", { d: true }), s(step.to?.name ?? "?", { c: step.to?.kind === "table" ? GOLD : LIGHT, b: true }), s(`  ${step.to?.kind ?? ""}  `, { d: true }), s(at(step.to), { d: true })]);
      const cont = prefix + (last ? "   " : "│  ");
      if (step.edge?.evidence) lines.push([s(cont + "   ", { d: true }), s(`proof: ${step.edge.evidence}`, { d: true })]);
      if (step.stop && step.stop !== "chain-end") lines.push([s(cont + "   ", { d: true }), s(`stops here (${step.stop})`, { c: KHAKI })]);
      if (step.next?.length) walk(step.next, cont);
    });
  };
  walk(r.steps ?? [], "");
  lines.push(blank());
  if ((r.steps ?? []).length === 0) {
    lines.push([s("Nothing leads out of this part that Cartograph could prove.", { c: KHAKI })]);
  } else {
    lines.push(r.reaches_table ? [s("✓ ", { c: GREEN }), s("reaches a database table")] : [s("○ ", { c: KHAKI }), s("does not reach a database table in what was proven")]);
  }
  if (r.refusals?.length) {
    lines.push(blank());
    lines.push(head("Nearby gaps"));
    for (const f of r.refusals) lines.push([s("  "), s(f.observation ?? "", { c: LIGHT }), s(`  ${f.status}  ${f.file}:${f.line}`, { d: true })]);
  }
  return lines;
}

/** A blast radius: everything that depends on one symbol. */
export function blast(json) {
  const r = json.result ?? {};
  const reached = [...(r.reached ?? [])].sort((a, b) => a.depth - b.depth || a.node.name.localeCompare(b.node.name));
  const edges = new Map((json.edges ?? []).map((e) => [e.id, e]));
  const lines = [];
  lines.push([s("If you change ", { d: true }), s(r.target?.name ?? "?", { c: LIGHT, b: true }), s(`  ${r.target?.kind ?? ""}`, { d: true })]);
  lines.push(blank());
  if (reached.length === 0) {
    lines.push([s("Nothing proven depends on it.", { c: KHAKI })]);
    return lines;
  }
  const maxDepth = reached.reduce((m, x) => Math.max(m, x.depth), 0);
  lines.push([s(n(reached.length), { c: GOLD, b: true }), s(` part${reached.length === 1 ? "" : "s"} of the code depend on it`), s(maxDepth > 1 ? `, up to ${maxDepth} steps away` : ", directly", { d: true })]);
  lines.push(blank());
  let depth = 0;
  for (const x of reached) {
    if (x.depth !== depth) {
      depth = x.depth;
      lines.push(head(depth === 1 ? "Directly" : `${depth} steps away`));
    }
    const via = edges.get(x.via);
    lines.push([s("  "), s(cell(x.node.name, 34), { c: LIGHT }), s(cell(INCOMING[via?.kind] ?? "", 27), { c: PINK }), s(at(x.node), { d: true })]);
  }
  lines.push(blank());
  lines.push([s("Only proven links count; anything under ", { d: true }), s("gaps", { c: PINK }), s(" could add more.", { d: true })]);
  return lines;
}

const STATUS = {
  ambiguous: "Several possible endpoints",
  "no-match": "No matching endpoint in the code",
  unsupported: "Address can't be read from the code",
};

/** The gaps: what Cartograph saw but could not prove, grouped by reason. */
export function gaps(json) {
  const all = json.matches ?? [];
  const lines = [];
  const proven = all.filter((m) => m.status === "exact" || m.status === "strong").length;
  lines.push([s(n(all.length), { b: true }), s(" web requests seen in the code;  "), s(n(proven), { c: GREEN, b: true }), s(" proven,  "), s(n(all.length - proven), { c: RED, b: true }), s(" not proven")]);
  lines.push(blank());
  for (const status of ["ambiguous", "no-match", "unsupported"]) {
    const group = all.filter((m) => m.status === status);
    if (group.length === 0) continue;
    lines.push([s(STATUS[status].toUpperCase(), { c: PINK, b: true }), s(`  ${n(group.length)}`, { c: GOLD })]);
    for (const m of group.slice(0, 40)) {
      lines.push([s("  "), s(cell(m.client_route, 46), { c: LIGHT }), s(`${m.client_file}:${m.client_line}`, { d: true }), s(m.unsupported_reason ? `  ${m.unsupported_reason}` : "", { c: KHAKI })]);
    }
    if (group.length > 40) lines.push([s(`  … and ${n(group.length - 40)} more`, { d: true })]);
    lines.push(blank());
  }
  if (all.length === proven) lines.push([s("Every web request Cartograph saw, it could prove.", { c: GREEN })]);
  return lines;
}

/** An engine error, with its hint and any candidates. */
export function failure(res) {
  const lines = [[s("✗ ", { c: RED, b: true }), s(res.error ?? "Something went wrong.", { c: RED })]];
  if (res.hint) lines.push([s("  "), s(res.hint, { d: true })]);
  if (Array.isArray(res.candidates) && res.candidates.length) {
    lines.push(blank());
    lines.push(head("Did you mean"));
    for (const c of res.candidates.slice(0, 12)) lines.push([s("  "), s(typeof c === "string" ? c : c.name ?? JSON.stringify(c), { c: LIGHT })]);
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
  const row = (k, v) => [s("  "), s(padEnd(k, 22), { c: PINK }), s(v)];
  return [
    head("Move around"),
    row("↑ ↓  Enter  ←", "browse folders in the left pane"),
    row("cd <folder>", "go to a folder (Tab completes)"),
    row("ls   pwd", "list or show this folder"),
    blank(),
    head("Ask Cartograph"),
    row("analyze   or   a", "map this folder: what it found and connected"),
    row("trace <name>  or  t", "follow where a function leads, step by step"),
    row("blast <name>  or  b", "see everything that depends on something"),
    row("gaps   or   g", "connections it saw but could not prove"),
    blank(),
    head("Screen"),
    row("Esc   Tab", "back to the folders; switch panes"),
    row("just type", "anything you type goes to the prompt"),
    row("PgUp PgDn", "scroll the output"),
    row("clear   help   q", "clear output, this help, quit"),
  ];
}
