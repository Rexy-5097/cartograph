/**
 * Impact of a change (Task 12, workstream B): grouping, ordering and — above
 * all — conservation. The grouping may arrange the Rust result; it may not
 * add to it, drop from it, or round it.
 */

import { describe, expect, it } from "vitest";

import type { BlastResult } from "../session";
import {
  type ImpactNodeInfo,
  areaOf,
  commonFolder,
  distanceText,
  groupImpact,
  impactRows,
} from "./impact";
import { layerOf } from "./model";

interface Part {
  label: string;
  kind: string;
  file?: string;
  line?: number;
}

function fixture(parts: Record<number, Part>, reached: [number, number, number][]) {
  const blast = {
    analysis: 1,
    target: 0,
    reached: reached.map(([node, depth, via]) => ({ node, depth, via, confidence: 0.85 })),
  } as unknown as BlastResult;
  const info = (id: number): ImpactNodeInfo | undefined => {
    const p = parts[id];
    return p === undefined
      ? undefined
      : { ...p, layer: layerOf(p.kind as never, p.file) };
  };
  return { blast, info };
}

describe("folders and areas", () => {
  it("finds the deepest folder every file shares", () => {
    expect(commonFolder(["apps/api/plane/db/a.py", "apps/api/plane/app/b.py"])).toBe("apps/api/plane");
    expect(commonFolder(["a/x.py", "b/y.py"])).toBe("");
    expect(commonFolder(["a/b/x.py"])).toBe("a/b");
    expect(commonFolder([])).toBe("");
  });

  it("names the area as the first folder below the shared one", () => {
    expect(areaOf("apps/api/plane/db/models/a.py", "apps/api/plane")).toBe("apps/api/plane/db");
    expect(areaOf("apps/api/plane/x.py", "apps/api/plane")).toBe("apps/api/plane");
    expect(areaOf("web/x.ts", "")).toBe("web");
    expect(areaOf("x.ts", "")).toBe("(top level)");
  });
});

describe("groupImpact", () => {
  const parts: Record<number, Part> = {
    0: { label: "Issue", kind: "class", file: "api/db/models/issue.py", line: 10 },
    1: { label: "IssueView", kind: "class", file: "api/app/views/issue.py", line: 40 },
    2: { label: "issue_list", kind: "function", file: "api/app/views/issue.py", line: 90 },
    3: { label: "test_issue", kind: "function", file: "api/tests/test_issue.py", line: 5 },
    4: { label: "IssueSerializer", kind: "class", file: "api/app/serializers/issue.py", line: 3 },
    5: { label: "issues", kind: "table" },
    6: { label: "useIssue", kind: "function", file: "web/hooks/use-issue.ts", line: 12 },
  };
  const { blast, info } = fixture(parts, [
    [2, 2, 21],
    [1, 1, 20],
    [3, 1, 22],
    [4, 1, 23],
    [5, 1, 24],
    [6, 3, 25],
  ]);
  const summary = groupImpact(blast, info);

  it("conserves every reached node, once", () => {
    const rows = impactRows(summary);
    expect(rows.map((r) => r.node).sort()).toEqual(blast.reached.map((r) => r.node).sort());
    expect(summary.total).toBe(blast.reached.length);
    expect(summary.application + summary.test).toBe(summary.total);
  });

  it("separates application code from tests, application first", () => {
    expect(summary.sections.map((s) => s.test)).toEqual([false, true]);
    expect(summary.application).toBe(5);
    expect(summary.test).toBe(1);
    expect(summary.sections[1]?.layers[0]?.areas[0]?.files[0]?.rows[0]?.label).toBe("test_issue");
  });

  it("groups by layer, then area, then file", () => {
    const app = summary.sections[0];
    expect(app?.layers.map((l) => l.layer)).toEqual(["frontend", "backend", "model", "database"]);
    const model = app?.layers.find((l) => l.layer === "model");
    // Application files span api/ and web/, so they share no folder and the
    // areas are the top-level folders.
    expect(app?.root).toBe("");
    expect(model?.areas.map((a) => a.area)).toEqual(["api"]);
    expect(app?.layers.find((l) => l.layer === "frontend")?.areas[0]?.area).toBe("web");
    expect(model?.areas[0]?.files.map((f) => f.file)).toEqual([
      "api/app/serializers/issue.py",
      "api/app/views/issue.py",
    ]);
  });

  it("keeps the file and line of every row that has one", () => {
    for (const row of impactRows(summary)) {
      if (row.kind !== "table") {
        expect(row.file).toBeDefined();
        expect(row.line).toBeDefined();
      }
    }
    const table = impactRows(summary).find((r) => r.kind === "table");
    expect(table?.file).toBeUndefined();
    expect(summary.sections[0]?.layers.find((l) => l.layer === "database")?.areas[0]?.area).toBeNull();
  });

  it("orders by distance, nearest first", () => {
    expect(summary.direct).toBe(4);
    expect(summary.maxDepth).toBe(3);
    const views = summary.sections[0]?.layers
      .find((l) => l.layer === "backend")
      ?.areas[0]?.files[0]?.rows.map((r) => r.depth);
    expect(views).toEqual([2]);
  });

  it("still lists a node it cannot describe", () => {
    const { blast: b, info: i } = fixture({}, [[99, 1, 7]]);
    const s = groupImpact(b, i);
    expect(s.total).toBe(1);
    expect(impactRows(s)[0]).toMatchObject({ node: 99, label: "node 99", layer: "other", via: 7 });
  });

  it("reports nothing for an empty result", () => {
    const { blast: b, info: i } = fixture({}, []);
    expect(groupImpact(b, i)).toMatchObject({ total: 0, sections: [], maxDepth: 0, direct: 0 });
  });

  it("lists all 280 dependents of a hub with no cap", () => {
    const many: Record<number, Part> = {};
    const reached: [number, number, number][] = [];
    for (let i = 1; i <= 280; i += 1) {
      const test = i % 7 === 0;
      many[i] = {
        label: `dep_${i}`,
        kind: "function",
        file: test ? `apps/api/plane/tests/test_${i}.py` : `apps/api/plane/app/views/v${i % 13}.py`,
        line: i,
      };
      reached.push([i, 1 + (i % 4), 1000 + i]);
    }
    const s = groupImpact(...(Object.values(fixture(many, reached)) as [BlastResult, never]));
    expect(s.total).toBe(280);
    expect(impactRows(s)).toHaveLength(280);
    expect(s.test).toBe(40);
    expect(s.application).toBe(240);
  });
});

describe("distanceText", () => {
  it("calls one step direct", () => {
    expect(distanceText(1)).toBe("direct");
    expect(distanceText(3)).toBe("3 steps");
  });
});
