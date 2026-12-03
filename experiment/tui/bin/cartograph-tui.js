#!/usr/bin/env node
// cartograph-tui: Cartograph's terminal user interface (DEMO). Opens full screen, starting in
// the current folder (or the one given), and restores the terminal on exit.

import path from "node:path";
import React from "react";
import { render } from "ink";

import App from "../src/app.js";
import { steadyScreen } from "../src/screen.js";

if (!process.stdin.isTTY || !process.stdout.isTTY) {
  console.error("cartograph-tui needs an interactive terminal. For scripts, use `cartograph --json`.");
  process.exit(2);
}

const start = path.resolve(process.argv[2] ?? process.cwd());
const enter = "\x1b[?1049h\x1b[H";
const leave = "\x1b[?1049l";
process.stdout.write(enter);
const restore = () => process.stdout.write(leave);
process.on("exit", restore);

const app = render(React.createElement(App, { start }), { exitOnCtrlC: false, stdout: steadyScreen(process.stdout), patchConsole: false });
await app.waitUntilExit();
