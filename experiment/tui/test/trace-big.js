// DEMO check: the trace diagram inside the interface on a large project.
// node test/trace-big.js <folder> <symbol>
import React from "react";
import { render } from "ink-testing-library";
import App from "../src/app.js";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const [folder, symbol] = process.argv.slice(2);
const app = render(React.createElement(App, { start: folder }));
await wait(400);
for (const c of `t ${symbol}`) { app.stdin.write(c); await wait(10); }
app.stdin.write("\r");
for (let i = 0; i < 400; i++) { await wait(100); if (!/Reading every file/.test(app.lastFrame())) break; }
await wait(300);
console.log(app.lastFrame());
app.unmount(); process.exit(0);
