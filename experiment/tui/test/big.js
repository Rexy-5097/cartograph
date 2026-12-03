// DEMO check on a large real project: `node test/big.js <folder>`.
import React from "react";
import { render } from "ink-testing-library";
import App from "../src/app.js";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const app = render(React.createElement(App, { start: process.argv[2] }));
const type = async (t) => { for (const c of t) { app.stdin.write(c); await wait(20); } };
const settle = async () => { for (let i = 0; i < 300; i++) { await wait(100); if (!/Reading every file/.test(app.lastFrame())) return; } };
await wait(400);
let t0 = Date.now(); await type("a"); app.stdin.write("\r"); await wait(300);
console.log("== while running ==\n" + app.lastFrame().split("\n").slice(2, 6).join("\n"));
await settle(); console.log(`== analyze (${Date.now() - t0} ms) ==\n` + app.lastFrame());
await type("b FFAdminUser"); app.stdin.write("\r"); await settle();
app.stdin.write("\x1B[6~"); await wait(200);
console.log("== blast FFAdminUser, after PgDn ==\n" + app.lastFrame());
app.unmount(); process.exit(0);
