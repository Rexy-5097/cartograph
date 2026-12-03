// DEMO check: serve a project's map on 127.0.0.1 and keep it up for a look.
// node test/mapserver.js <folder>   (Ctrl+C stops it)
import { findScene, runScene } from "../src/engine.js";
import { serveMap, toMapData } from "../src/mapserver.js";
const folder = process.argv[2];
const res = await runScene(findScene().path, folder);
if (!res.ok) throw new Error(res.error);
const data = toMapData(res.json, folder);
const url = await serveMap(data);
console.log(`${url}/  ${data.nodes.length} parts, ${data.edges.length} links, ${data.totals.refused} refused, ${data.nodes.filter((n) => n[3]).length} tests`);
