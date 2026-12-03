// DEMO check: the full-screen map in the interface. node test/map.js <folder> [name]
import React from "react";
import { render } from "ink-testing-library";
import App from "../src/app.js";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const app = render(React.createElement(App, { start: process.argv[2] }));
const name = process.argv[3] ?? "FFAdminUser";
const type = async (t) => { for (const c of t) { app.stdin.write(c); await wait(15); } };
const settle = async () => { for (let i = 0; i < 400; i++) { await wait(100); if (!/Reading every file/.test(app.lastFrame())) return; } };
const out = (title, all = false) => {
  const f = app.lastFrame().split("\n");
  console.log(`== ${title} ==\n` + (all ? f : [...f.slice(0, 3), "   …", ...f.slice(-4)]).join("\n"));
};
await wait(400);
await type("m"); app.stdin.write("\r"); await settle(); await wait(300);
out("m: full screen", true);
app.stdin.write("+"); await wait(150);
out("+ zooms");
app.stdin.write("/"); await wait(50); await type(name); await wait(100);
out("/ opens the find line");
app.stdin.write("\r"); await wait(500);
out(`${name} found`);
app.stdin.write("c"); await wait(100);
out("c clears");
app.stdin.write("\x1B"); await wait(150);
out("Esc: back to the panes, map in the output pane");
app.stdin.write("f"); await wait(150);
out("f: full screen again");
app.unmount(); process.exit(0);
