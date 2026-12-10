// DEMO check: `m` serves the map on 127.0.0.1 and says where. No browser is opened.
// node test/map-browser.js <folder> [name]
import React from "react";
import { render } from "ink-testing-library";
process.env.CARTOGRAPH_NO_BROWSER = "1";
const { default: App } = await import("../src/app.js");
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const app = render(React.createElement(App, { start: process.argv[2] }));
const type = async (t) => { for (const c of t) { app.stdin.write(c); await wait(15); } };
const settle = async () => { for (let i = 0; i < 400; i++) { await wait(100); if (/MAP, IN YOUR BROWSER|could not|No part|Nothing to map|no TypeScript/.test(app.lastFrame())) return; } };
const pane = () => app.lastFrame().split("\n").slice(3, 16).map((l) => l.slice(31)).join("\n");
await wait(400);
await type(`m ${process.argv[3] ?? "FFAdminUser"}`); app.stdin.write("\r"); await settle();
console.log(pane());
const url = /http:\/\/127\.0\.0\.1:\d+/.exec(app.lastFrame())?.[0];
const page = await fetch(`${url}/`);
const data = await (await fetch(`${url}/map.json`)).json();
const other = await fetch(`${url}/../../etc`);
console.log(`page ${page.status} ${page.headers.get("content-type")}; map.json ${data.nodes.length} parts ${data.edges.length} links; other paths ${other.status}`);
// The page's scripts: the shared map and three.js, each on its exact route.
for (const p of ["/map3d.js", "/vendor/three.module.js", "/vendor/addons/controls/OrbitControls.js", "/vendor/addons/other.js"]) {
  const r = await fetch(`${url}${p}`);
  console.log(`${p} ${r.status} ${r.headers.get("content-type") ?? ""} ${r.ok ? `${(await r.text()).length} bytes` : ""}`);
}
// A request naming another host (DNS rebinding) is refused.
const http = await import("node:http");
const port = new URL(url).port;
const foreign = await new Promise((done) =>
  http.get({ host: "127.0.0.1", port, path: "/map.json", headers: { Host: `evil.example:${port}` } }, (r) => done(r.statusCode)),
);
console.log(`foreign Host ${foreign}`);
await type("m NoSuchPart"); app.stdin.write("\r"); await wait(300);
console.log(pane().split("\n").slice(0, 3).join("\n"));
app.unmount(); process.exit(0);
