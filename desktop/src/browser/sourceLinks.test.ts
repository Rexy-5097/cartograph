/**
 * Source navigation (Task 12.1): which locations may open a preview.
 *
 * The last block reads the Rust preview rule and the window's wiring from
 * source, so a change to either that would make a link lie fails here.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import {
  NO_PREVIEW_REASON,
  availabilityOf,
  countUnavailable,
  previewFailedText,
  previewPredicate,
  previewableFiles,
  unavailableNote,
} from "./sourceLinks";

const read = (relative: string) => readFileSync(fileURLToPath(new URL(relative, import.meta.url)), "utf8");

describe("previewable files", () => {
  const files = previewableFiles({
    nodes: [
      { id: 1, file: "app/views.py", line: 3 },
      { id: 2, file: "app/views.py", line: 40 },
      { id: 3 },
      { id: 4, file: "" },
      { id: 5, file: "web/api.ts" },
    ],
  });

  it("is exactly the set of node files", () => {
    expect([...files].sort()).toEqual(["app/views.py", "web/api.ts"]);
  });

  it("classifies a location by its file, exactly as named", () => {
    const can = previewPredicate(files);
    expect(availabilityOf("app/views.py", can)).toBe("available");
    expect(availabilityOf("web/unindexed.ts", can)).toBe("not-in-analysis");
    // No normalisation: the server compares the path exactly, so must this.
    expect(availabilityOf("./app/views.py", can)).toBe("not-in-analysis");
    expect(availabilityOf("APP/views.py", can)).toBe("not-in-analysis");
  });

  it("is empty for an analysis with no located nodes", () => {
    expect(previewableFiles({ nodes: [] }).size).toBe(0);
  });
});

describe("counting and explaining unavailable files", () => {
  const can = (f: string) => f.startsWith("app/");

  it("counts distinct files", () => {
    expect(countUnavailable(["app/a.py", "web/b.ts", "web/b.ts", "web/c.ts"], can)).toEqual({ total: 3, unavailable: 2 });
    expect(countUnavailable([], can)).toEqual({ total: 0, unavailable: 0 });
  });

  it("says nothing when every file can be previewed", () => {
    expect(unavailableNote(5, 0, "files")).toBeNull();
  });

  it("states the count and the reason, and promises the locations stay listed", () => {
    const note = unavailableNote(74, 72, "files");
    expect(note).toContain("72 of 74 files have no source preview");
    expect(note).toContain("contain at least one part of this analysis's map");
    expect(note).toContain("Their paths and line numbers are still listed.");
    expect(unavailableNote(2, 1, "files")).toContain("1 of 2 files has no source preview");
    expect(unavailableNote(19, 19, "files")).toContain("All 19 files have no source preview");
    expect(unavailableNote(1, 1, "file")).toContain("The file has no source preview");
  });

  it("words a failed preview differently from an unavailable one", () => {
    const failed = previewFailedText("app/views.py", 12, "The file could not be read.");
    expect(failed).toBe("The source preview of app/views.py:12 could not be opened: The file could not be read.");
    expect(failed).not.toContain("no source preview");
    expect(NO_PREVIEW_REASON).not.toContain("could not be opened");
    expect(previewFailedText("a.py", undefined, "x")).toBe("The source preview of a.py could not be opened: x");
  });
});

describe("contracts the predicate depends on", () => {
  it("the server still previews only files a node or an edge cites", () => {
    const rust = read("../../../crates/cartograph-desktop/src/source.rs");
    const cited = rust.slice(rust.indexOf("fn cited("), rust.indexOf("fn not_available("));
    expect(cited).toContain(".nodes()");
    expect(cited).toContain(".edges()");
    expect(cited).toMatch(/l\.file\(\) == file/);
    expect(rust).toContain('"That file is not part of this analysis."');
  });

  it("the report lists every node with its file", () => {
    const rust = read("../../../crates/cartograph-desktop/src/report.rs");
    expect(rust).toMatch(/pub nodes: Vec<NodeLocation>/);
    expect(rust).toMatch(/pub file: Option<String>/);
  });

  it("the window passes the predicate to both lists and reports failed previews as failures", () => {
    const app = read("./BrowserApp.tsx");
    expect(app).toMatch(/previewableFiles\(report\)/);
    expect(app.match(/canPreview=\{canPreview\}/g)).toHaveLength(2);
    const showSource = app.slice(app.indexOf("const showSource"), app.indexOf("const runTrace"));
    expect(showSource).toContain("previewFailedText(");
    expect(showSource).toContain('error.kind !== "staleSelection"');
  });
});
