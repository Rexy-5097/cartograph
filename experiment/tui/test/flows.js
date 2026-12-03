// Drives the demo interface with keystrokes and prints each screen. DEMO
// check: `node test/flows.js`. Runs the real engine on the repository's own
// `blast` test fixture.

import path from "node:path";
import { fileURLToPath } from "node:url";
import React from "react";
import { render } from "ink-testing-library";

import App from "../src/app.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const fixtures = path.resolve(here, "../../../crates/cartograph-cli/tests/fixtures");

const KEY = { down: "\x1B[B", up: "\x1B[A", enter: "\r", tab: "\t", esc: "\x1B", left: "\x1B[D" };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

const app = render(React.createElement(App, { start: fixtures }));
const press = async (keys, ms = 120) => {
  for (const k of keys) {
    app.stdin.write(k);
    await wait(25);
  }
  await wait(ms);
};
const type = (text) => press([...text]);
const screen = (title) => {
  console.log(`\n===== ${title} =====`);
  console.log(app.lastFrame());
};
/** Waits until the screen stops showing the busy spinner. */
const settle = async () => {
  for (let i = 0; i < 100; i++) {
    await wait(100);
    if (!/Reading every file/.test(app.lastFrame())) return;
  }
};

await wait(300);
screen("start");
await press([KEY.down, KEY.enter]);
screen("entered blast/");
await press([KEY.esc]);
await type("a");
await press([KEY.enter]);
await settle();
screen("analyze");
await type("trace loadOrders");
await press([KEY.enter]);
await settle();
screen("trace loadOrders");
await type("blast orders");
await press([KEY.enter]);
await settle();
screen("blast orders");
await type("gaps");
await press([KEY.enter]);
await settle();
screen("gaps");
await type("trace NoSuch");
await press([KEY.enter]);
await settle();
screen("trace NoSuch (error)");
await type("cd ..");
await press([KEY.enter]);
await type("cd bl");
await press([KEY.tab]);
screen("cd bl<Tab>");
await press([KEY.enter]);
await type("help");
await press([KEY.enter]);
screen("help");
app.unmount();
process.exit(0);
