// A steady screen for Ink. DEMO.
//
// Ink redraws by erasing every line it drew and writing the frame again, and
// clears the whole terminal when the frame is as tall as the window. Seven
// times a second (the map's and the diagram's motion) that shows as blinking.
// This stands in for stdout: it takes Ink's frame, drops its erase codes, and
// rewrites only the lines that changed, each at its own row, inside a
// synchronized update so the terminal shows a frame whole or not at all.
// Nothing is erased on screen, and a frame never scrolls the terminal.

const ERASE = /\x1b\[2K|\x1b\[1A|\x1b\[G|\x1b\[2J|\x1b\[3J|\x1b\[H|\x1b\[0f|\x1bc/g;
const BEGIN = "\x1b[?2026h";
const END = "\x1b[?2026l";

/** A stdout for Ink's `render(..., { stdout })`, writing to `real`. */
export function steadyScreen(real) {
  let shown = [];
  const reset = () => {
    shown = [];
    real.write("\x1b[2J");
  };
  real.on("resize", reset);

  const write = (data, ...rest) => {
    const text = String(data).replace(ERASE, "");
    const lines = text.split("\n");
    if (lines[lines.length - 1] === "") lines.pop();
    const rows = real.rows || 30;
    let out = "";
    for (let i = 0; i < Math.min(rows, Math.max(lines.length, shown.length)); i++) {
      const line = lines[i] ?? "";
      if (line === shown[i]) continue;
      out += `\x1b[${i + 1};1H${line}\x1b[0m\x1b[K`;
    }
    shown = lines.slice(0, rows);
    if (out) real.write(BEGIN + out + END);
    const done = rest.find((r) => typeof r === "function");
    if (done) done();
    return true;
  };

  return new Proxy(real, {
    get(target, prop) {
      if (prop === "write") return write;
      const value = target[prop];
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}
