// DEMO check: the map as it is drawn full screen. node test/map-draw.js <folder> [cols] [rows] [name]
import { findScene, runScene } from "../src/engine.js";
import { drawMap, findPart, legend, prepare } from "../src/map.js";
const [folder, cols = "180", rows = "48", name] = process.argv.slice(2);
const res = await runScene(findScene().path, folder);
if (!res.ok) throw new Error(res.error);
const prep = prepare(res.json, false);
const focus = name ? findPart(prep, name) : -1;
const view = { zoom: 1, cx: 0.5, cy: 0.5, focus };
const w = Number(cols);
const lines = [...drawMap(prep, w, Number(rows) - 4, 5, view), ...legend(prep, view, false, true)];
console.log(lines.map((segs) => segs.map((x) => x.t).join("")).join("\n"));
