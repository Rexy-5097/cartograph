// Prints the trace diagram for a symbol in a folder, at a width: DEMO check.
// node test/diagram.js <folder> <symbol> [width]
import { spawnSync } from "node:child_process";
import { findEngine } from "../src/engine.js";
import { traceDiagram } from "../src/diagram.js";
const [folder, symbol, width = "80"] = process.argv.slice(2);
const r = spawnSync(findEngine().path, ["trace", symbol, "--path", ".", "--json"], { cwd: folder, encoding: "utf8" });
const d = traceDiagram(JSON.parse(r.stdout), Number(width), 0);
for (const line of d.lines) console.log(line.map((s) => s.t).join(""));
console.log(`(${d.shown} of ${d.total} routes shown)`);
