// DEMO check: the whole-project map in the interface. node test/map.js <folder>
import React from "react";
import { render } from "ink-testing-library";
import App from "../src/app.js";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const app = render(React.createElement(App, { start: process.argv[2] }));
const type = async (t) => { for (const c of t) { app.stdin.write(c); await wait(10); } };
const settle = async () => { for (let i = 0; i < 400; i++) { await wait(100); if (!/Reading every file/.test(app.lastFrame())) return; } };
const out = (title) => console.log(`== ${title} ==\n` + app.lastFrame().split("\n").slice(2, -4).map((l) => l.slice(30)).join("\n"));
await wait(400);
await type("m"); app.stdin.write("\r"); await settle(); await wait(300);
out("map");
app.stdin.write("\x1B"); await wait(50); app.stdin.write("\t"); await wait(50);
app.stdin.write("+"); await wait(80); app.stdin.write("+"); await wait(200);
out("zoomed in twice");
app.stdin.write("0"); await wait(50); app.stdin.write("\t"); await wait(50);
await type("m FFAdminUser"); app.stdin.write("\r"); await wait(500);
out("m FFAdminUser");
app.unmount(); process.exit(0);
