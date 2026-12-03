// DEMO check: the steady screen sends only changed lines, never erase codes.
import { EventEmitter } from "node:events";
import ansiEscapes from "ansi-escapes";
import { steadyScreen } from "../src/screen.js";
const real = Object.assign(new EventEmitter(), { rows: 5, columns: 20, isTTY: true, sent: [], write(s) { this.sent.push(s); return true; } });
const screen = steadyScreen(real);
screen.write("one\ntwo\nthree\n");
screen.write(ansiEscapes.eraseLines(4) + "one\nTWO\nthree\n");
screen.write(ansiEscapes.clearTerminal + "one\nTWO\nthree\n");
screen.write(ansiEscapes.eraseLines(4) + "one\n");
const show = (s) => JSON.stringify(s).replace(/\u001b/g, "ESC");
real.sent.forEach((s, i) => console.log(i, show(s)));
const bad = real.sent.some((s) => /\x1b\[2K|\x1b\[2J|\x1b\[1A/.test(s));
console.log(real.sent.length === 3 && !bad ? "PASS: 3 writes (first frame, one changed line, two cleared lines), no erasing" : "FAIL");
console.log("columns via proxy:", screen.columns, "isTTY:", screen.isTTY);
