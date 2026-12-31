/**
 * Integration tests for the Task 12 panels, rendered to static markup with
 * `react-dom/server` (no browser, no new dependency). A closed `<details>`
 * still renders its rows into the document, so "nothing is cut" can be
 * checked by counting what reached the markup.
 *
 * The last block checks the layout and colour contracts in `browser.css` and
 * `model.ts`: nothing positioned over the canvas, and no layer drawn in a
 * brand colour. They stand in for pixel tests, which would need a browser
 * dependency this task may not add; the screenshots in the Task 12 report
 * are the visual check.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import EvidencePanel from "../EvidencePanel";
import type { BlastResult, EvidenceRecord, PrefixDefault, Scene } from "../session";
import type { AnalysisReport, FileDiagnostic, RequestDecision, Totals } from "./api";
import DiagnosticsView from "./DiagnosticsView";
import GapsView from "./GapsView";
import ImpactPanel from "./ImpactPanel";
import type { ImpactNodeInfo } from "./impact";
import { LAYER_COLOR, layerOf } from "./model";
import { filterSummary } from "./plain";
import Report from "./Report";
import ShowMore from "./ShowMore";
import { previewPredicate, previewableFiles } from "./sourceLinks";

const noop = () => undefined;
const count = (html: string, needle: string) => html.split(needle).length - 1;

function report(over: Partial<AnalysisReport> = {}): AnalysisReport {
  return {
    analysis: 1,
    totals: { files_failed: 0, files_with_diagnostics: 0 } as AnalysisReport["totals"],
    languages: {},
    decisions: [],
    ormAmbiguous: [],
    diagnostics: [],
    nodes: [],
    elapsedMs: 1,
    ...over,
  } as AnalysisReport;
}

describe("ImpactPanel", () => {
  const parts = new Map<number, ImpactNodeInfo>();
  parts.set(0, { label: "ProjectMember", kind: "class", file: "apps/api/plane/db/models/project.py", line: 200, layer: "model" });
  const reached: BlastResult["reached"] = [];
  for (let i = 1; i <= 280; i += 1) {
    const test = i % 10 === 0;
    const file = test ? `apps/api/plane/tests/test_${i}.py` : `apps/api/plane/app/views/view_${i % 17}.py`;
    parts.set(i, { label: `dep_${i}`, kind: "function", file, line: i * 3, layer: layerOf("function", file) });
    reached.push({ node: i, depth: 1 + (i % 3), confidence: 0.85, via: 5000 + i } as BlastResult["reached"][number]);
  }
  const blast = { analysis: 1, target: 0, reached } as unknown as BlastResult;
  const html = renderToStaticMarkup(
    <ImpactPanel
      blast={blast}
      label={(id) => parts.get(id)?.label ?? `node ${id}`}
      info={(id) => parts.get(id)}
      onNode={noop}
      onEdge={noop}
      onSource={noop}
    />,
  );

  it("renders every one of 280 dependents: no cap", () => {
    expect(count(html, 'class="bx-impact-row"')).toBe(280);
    expect(html).toContain("280 parts depend on it");
    expect(html).toContain("252 in application code");
    expect(html).toContain("28 in automated tests");
  });

  it("lists application code before tests", () => {
    expect(html.indexOf("Application code")).toBeGreaterThan(-1);
    expect(html.indexOf("Application code")).toBeLessThan(html.indexOf("Automated tests"));
  });

  it("gives every row its file, line, distance, confidence and proof", () => {
    expect(html).toContain("view_1.py:3");
    expect(html).toContain('title="apps/api/plane/app/views/view_1.py:3"');
    expect(count(html, ">proof<")).toBe(280);
    expect(count(html, 'class="bx-impact-conf"')).toBe(280);
    expect(html).toContain("not a probability");
  });

  it("marks the parts whose path rests on a setting's default, and no other (#328)", () => {
    expect(html).not.toContain("(default)");
    const one = reached.slice(0, 3).map((entry, i) => (i === 1 ? { ...entry, restsOnDefault: true } : entry));
    const marked = renderToStaticMarkup(
      <ImpactPanel blast={{ ...blast, reached: one } as BlastResult} label={(id) => `node ${id}`}
        info={(id) => parts.get(id)} onNode={noop} onEdge={noop} onSource={noop} />,
    );
    expect(count(marked, "(default)")).toBe(1);
    // Then not everything counted is proved, and the note says so.
    expect(html).toContain("Only proven connections count, so anything under “Gaps in the map”");
    expect(marked).not.toContain("Only proven connections count");
    expect(marked).toContain("which hold only while a setting keeps its default. Anything under");
  });

  it("says when nothing depends on the target", () => {
    const empty = renderToStaticMarkup(
      <ImpactPanel blast={{ ...blast, reached: [] } as BlastResult} label={() => "X"} info={() => undefined}
        onNode={noop} onEdge={noop} onSource={noop} />,
    );
    expect(empty).toContain("No other code is proven to depend on it.");
  });
});

describe("EvidencePanel", () => {
  const record: EvidenceRecord = {
    analysis: 1, edge: 3, kind: "http-call",
    source: { id: 0, label: "load", kind: "function" },
    target: { id: 1, label: "read_users", kind: "function" },
    confidence: 0.49, calibrated: false, provenance: "route-matcher", deterministic: true,
    evidence: "GET /api/v1/users matched", location: { file: "web/api.ts", line: 1, column: null },
  };
  const shown = (r: EvidenceRecord) => renderToStaticMarkup(<EvidencePanel record={r} onClose={noop} />);

  it("has a row for what an edge rests on, only when it rests on something (#328)", () => {
    expect(shown(record)).not.toContain("Rests on a default");
    const marked = shown({
      ...record,
      prefixDefaults: [{ setting: "settings.API_V1_STR", value: "/api/v1", file: "app/config.py", line: 4, kind: "setting" }],
    });
    expect(marked).toContain("Rests on a default");
    expect(marked).toContain("(app/config.py:4)");
  });
});

describe("GapsView", () => {
  const candidate = {
    route: "GET /api/items/{id}",
    file: "api/routes.py",
    line: 7,
    handler: "get_item",
    confidence: 0.6,
    methodCompatibility: "Exact",
    pathCompatibility: "VariableAligned",
    reasons: ["MethodExact", "StaticSegmentsAgree(0)", "ClientValueUnknown(2)"],
  };
  const decisions: RequestDecision[] = [
    ...Array.from({ length: 30 }, (_, i): RequestDecision => ({
      clientFile: "web/client.ts",
      clientLine: i + 1,
      clientRoute: `GET {base}/x/${i}`,
      status: "unsupported",
      unsupportedReason: "ClientPrefixUnresolved",
      candidates: [],
    })),
    { clientFile: "web/items.ts", clientLine: 4, clientRoute: "GET /api/items/{?}", status: "ambiguous", candidates: [candidate, { ...candidate, route: "GET /api/{kind}/{id}", reasons: ["NoDiscriminatingStaticSegment"] }] },
  ];
  const html = renderToStaticMarkup(
    <GapsView report={report({ decisions })} refusals={decisions} routeNodes={[]} onSource={noop}
      canPreview={() => true} onRouteNode={noop} />,
  );

  it("says which candidate rests on a setting's default (#328)", () => {
    expect(html).not.toContain("Rests on a default");
    const prefixDefaults = [{ setting: "settings.API", value: "/api", file: "app/config.py", line: 4, kind: "setting" }];
    const tied: RequestDecision = {
      clientFile: "web/items.ts", clientLine: 4, clientRoute: "GET /api/items", status: "ambiguous",
      provedRivalOfDefault: true,
      candidates: [{ ...candidate, prefixDefaults }, candidate],
    };
    const out = renderToStaticMarkup(
      <GapsView report={report({ decisions: [tied] })} refusals={[tied]} routeNodes={[]} onSource={noop}
        canPreview={() => true} onRouteNode={noop} />,
    );
    expect(count(out, "Rests on a default")).toBe(1);
    expect(out).toContain("settings.API keeps its default");
    expect(out).toContain("rests on a setting");
  });

  it("explains each reason in plain language and keeps the code", () => {
    expect(html).toContain("Unknown start of the address");
    expect(html).toContain("ClientPrefixUnresolved");
    expect(html).toContain("Several routes fit equally well");
  });

  it("shows every candidate with every recorded reason", () => {
    expect(html).toContain("2 candidate routes");
    expect(html).toContain("GET /api/{kind}/{id}");
    expect(html).toContain("path part 3: the request&#x27;s value is only known when the app runs");
    expect(html).toContain("ClientValueUnknown(2)");
    expect(html).toContain("nothing distinguishes this route");
    expect(html).toContain("part of the request&#x27;s path is only known when the app runs");
  });

  it("states how many of a long list it shows", () => {
    expect(html).toContain("Showing 25 of 30 requests");
    expect(html).toContain("Show all 30");
  });

  it("never presents a gap as proof of absence", () => {
    expect(html).toContain("A gap is not proof that nothing is connected.");
  });
});

describe("Report", () => {
  it("does not say that everything was proved when a link rests on a default (#328)", () => {
    const linked = (prefixDefaults?: PrefixDefault[]): RequestDecision => ({
      clientFile: "web/a.ts", clientLine: 1, clientRoute: "GET /api/users", status: "strong",
      candidates: [{
        route: "GET /api/users", file: "app/main.py", line: 9, confidence: 0.4, methodCompatibility: "Exact",
        pathCompatibility: "ExactStatic", reasons: [], ...(prefixDefaults === undefined ? {} : { prefixDefaults }),
      }],
    });
    const scene = { nodes: [], edges: [] } as unknown as Scene;
    const shown = (decision: RequestDecision) =>
      renderToStaticMarkup(
        <Report repository="shop" scene={scene} layerOfNode={new Map()} isTest={() => false} technical={null}
          report={report({ decisions: [decision], totals: { files: 2, nodes: 2, edges: 1, routes: 1, ambiguous: 0, no_match: 0, unsupported: 0 } as Totals, languages: {} })}
          onOpenMap={noop} onOpenGaps={noop} onImpact={noop} onFollow={noop} />,
      );
    expect(shown(linked())).toContain("every connection it saw, it could prove");
    const onDefault = shown(linked([{ setting: "settings.API", value: "/api", file: "c.py", line: 4, kind: "setting" }]));
    expect(onDefault).not.toContain("every connection it saw, it could prove");
    expect(onDefault).toContain("It refused nothing, but some connections hold only while a setting keeps the default");
  });
});

describe("DiagnosticsView", () => {
  const diagnostics: FileDiagnostic[] = Array.from({ length: 45 }, (_, i) => ({
    file: `pkg/m${i}.py`,
    line: i + 1,
    severity: "error",
    kind: "syntax",
    message: `unexpected token ${i}`,
  }));
  const html = renderToStaticMarkup(
    <DiagnosticsView report={report({ diagnostics })} onSource={noop} canPreview={() => true} />,
  );

  it("groups by file and states how many files it shows", () => {
    expect(html).toContain("45 diagnostics in 45 files");
    expect(html).toContain("Showing 30 of 45 files");
    expect(html).toContain("unexpected token 0");
  });

  it("makes each line a link to the source", () => {
    expect(html).toMatch(/<button type="button" class="bx-link" aria-label="Open the source of pkg\/m0.py at line 1">1<\/button>/);
  });
});

describe("source navigation (Task 12.1)", () => {
  // The preview API serves only files the graph cites. These two files hold
  // nodes; every other file named below does not, so it must be text.
  const nodes = [
    { id: 1, file: "app/views.py", line: 3 },
    { id: 2, file: "web/api.ts", line: 9 },
  ];
  const canPreview = previewPredicate(previewableFiles({ nodes }));
  /** The opening tag of a link to `file`, if the markup has one. */
  const linkTo = (html: string, file: string) => html.includes(`aria-label="Open the source of ${file}`);

  const diagnostics: FileDiagnostic[] = [
    { file: "app/views.py", line: 12, severity: "error", kind: "SyntaxError", message: "unparseable region" },
    { file: "web/__tests__/broken.test.tsx", line: 21, severity: "error", kind: "SyntaxError", message: "unparseable region" },
  ];
  const diag = renderToStaticMarkup(
    <DiagnosticsView report={report({ diagnostics, nodes })} onSource={noop} canPreview={canPreview} />,
  );

  it("keeps a previewable diagnostics location clickable", () => {
    expect(diag).toMatch(
      /<button type="button" class="bx-link" aria-label="Open the source of app\/views.py at line 12">12<\/button>/,
    );
  });

  it("shows an unavailable diagnostics location as text with its path and line", () => {
    expect(linkTo(diag, "web/__tests__/broken.test.tsx")).toBe(false);
    expect(diag).toContain('<code class="bx-path">web/__tests__/broken.test.tsx</code>');
    expect(diag).toContain('<span class="bx-loc-static" data-preview="unavailable">21</span>');
    expect(count(diag, ">no preview<")).toBe(1);
    expect(diag).toContain("1 of 2 files has no source preview");
  });

  const route = (file: string, line: number) => ({
    route: "GET /api/items/{id}",
    file,
    line,
    confidence: 0.6,
    methodCompatibility: "Exact",
    pathCompatibility: "VariableAligned",
    reasons: ["MethodExact"],
  });
  const decisions: RequestDecision[] = [
    {
      clientFile: "web/api.ts",
      clientLine: 9,
      clientRoute: "GET /api/items/{?}",
      status: "ambiguous",
      candidates: [route("app/views.py", 40), route("api/urls.py", 7)],
    },
    { clientFile: "web/unindexed.ts", clientLine: 4, clientRoute: "GET /x", status: "no-match", candidates: [] },
  ];
  const gaps = renderToStaticMarkup(
    <GapsView report={report({ decisions, nodes })} refusals={decisions} routeNodes={[]} onSource={noop}
      canPreview={canPreview} onRouteNode={noop} />,
  );

  it("keeps a previewable request location clickable", () => {
    expect(gaps).toContain('aria-label="Open the source of web/api.ts at line 9">line 9</button>');
    expect(gaps).toContain('aria-label="Open the source of web/api.ts"><code class="bx-path">web/api.ts</code></button>');
  });

  it("shows an unavailable request location as text with its path and line", () => {
    expect(linkTo(gaps, "web/unindexed.ts")).toBe(false);
    expect(gaps).toContain(
      '<span class="bx-loc-static" data-preview="unavailable"><code class="bx-path">web/unindexed.ts</code></span>',
    );
    expect(gaps).toContain('<span class="bx-loc-static" data-preview="unavailable">line 4</span>');
  });

  it("shows an unavailable candidate route as text with its path and line", () => {
    expect(linkTo(gaps, "api/urls.py")).toBe(false);
    expect(gaps).toContain('<span class="bx-loc-static" data-preview="unavailable">api/urls.py:7</span>');
    // The previewable candidate beside it stays a link.
    expect(gaps).toContain('aria-label="Open the source of app/views.py at line 40"');
  });

  it("marks and explains every unavailable location, and drops none", () => {
    // One marker on the unavailable file heading, one on the candidate.
    expect(count(gaps, ">no preview<")).toBe(2);
    expect(gaps).toContain("2 of 4 files named here have no source preview");
    expect(gaps).toContain("Their paths and line numbers are still listed.");
    for (const text of ["web/api.ts", "web/unindexed.ts", "app/views.py", "api/urls.py"]) {
      expect(gaps).toContain(text);
    }
    // The marker explains itself on hover and is not a control.
    expect(gaps).toMatch(/<span class="bx-no-preview" title="The source preview opens only files that contain/);
  });

  it("offers no control for an unavailable location", () => {
    for (const html of [diag, gaps]) {
      for (const m of html.matchAll(/<button[^>]*>([\s\S]*?)<\/button>/g)) {
        const label = m[0];
        for (const file of ["web/__tests__/broken.test.tsx", "web/unindexed.ts", "api/urls.py"]) {
          expect(label, file).not.toContain(file);
        }
      }
    }
  });

  it("adds no note when every file can be previewed", () => {
    const all = renderToStaticMarkup(
      <DiagnosticsView report={report({ diagnostics, nodes })} onSource={noop} canPreview={() => true} />,
    );
    expect(all).not.toContain("no preview");
  });
});

describe("ShowMore", () => {
  it("renders the first step and counts the rest", () => {
    const html = renderToStaticMarkup(
      <ShowMore items={Array.from({ length: 120 }, (_, i) => i)} step={50} noun="items" render={(i) => <li key={i}>{i}</li>} />,
    );
    expect(count(html, "<li>")).toBe(50);
    expect(html).toContain("Showing 50 of 120 items");
    expect(html).toContain("Show 50 more");
  });

  it("adds no line when everything fits", () => {
    const html = renderToStaticMarkup(<ShowMore items={[1, 2]} noun="items" render={(i) => <li key={i}>{i}</li>} />);
    expect(html).not.toContain("Showing");
  });
});

describe("filter summary", () => {
  it("says what the filters hide", () => {
    expect(filterSummary(0, 0)).toBe("Every part and connection shown");
    expect(filterSummary(1, 2)).toBe("Hidden: 1 part of the system and 2 connection kinds");
    expect(filterSummary(0, null)).toBe("This view shows direct calls and imports only");
  });
});

describe("layout and colour contracts", () => {
  // Comments removed, so a rule's selector is only its selector.
  const css = readFileSync(fileURLToPath(new URL("./browser.css", import.meta.url)), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    "",
  );

  /** The declarations of every rule whose selector list names `selector`. */
  const rulesFor = (selector: string) =>
    [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
      .filter((m) => (m[1] ?? "").split(",").some((s) => s.trim() === selector))
      .map((m) => m[2] ?? "");

  it("positions no panel over the canvas", () => {
    expect(css).not.toContain(".bx-overlay");
    for (const selector of [".bx-filterbar", ".bx-legend", ".bx-results"]) {
      expect(rulesFor(selector).length, selector).toBeGreaterThan(0);
      for (const body of rulesFor(selector)) {
        expect(body, selector).not.toMatch(/position:\s*(absolute|fixed)/);
      }
    }
    // The map area is a column: filter bar, canvas, results.
    expect(rulesFor(".bx-canvas-area").join(";")).toMatch(/flex-direction:\s*column/);
  });

  it("draws no layer in a brand colour", () => {
    const brand = [...css.matchAll(/--cg-[a-z-]+:\s*(#[0-9a-f]{6})/gi)].map((m) => (m[1] ?? "").toLowerCase());
    expect(brand.length).toBeGreaterThan(4);
    for (const colour of Object.values(LAYER_COLOR)) {
      expect(brand).not.toContain(colour.toLowerCase());
    }
  });
});
