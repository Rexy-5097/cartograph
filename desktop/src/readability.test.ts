/**
 * Graph readability (Task 12, workstream A): the label policy, emphasis,
 * hover neighbourhoods, arrowheads and framing — all checked without a GPU,
 * which is why the rules live in `readability.ts` rather than in GraphView.
 */

import { describe, expect, it } from "vitest";

import { buildGraph } from "./graph";
import {
  FADED_EDGE,
  FADED_NODE,
  type FramableRenderer,
  HOVER_BOX,
  type LabelBoard,
  type LabelContext,
  LABEL_ALL_UP_TO,
  LANDMARK_LABELS,
  type ReduceContext,
  createLabelDrawer,
  drawNodeHover,
  fitRenderer,
  forcedLabelKeys,
  frameFor,
  isNodeHidden,
  landmarkKeys,
  neighbourhood,
  reduceEdge,
  reduceNode,
  visibleNodeKeys,
} from "./readability";
import type { EdgeKind, NodeKind, Scene } from "./session";
import { ARROW_HEAD, SIGMA_SETTINGS } from "./sigmaSettings";

/** The README example: a TypeScript call, a Python route, an ORM model, a table. */
function readmeScene(): Scene {
  const node = (id: number, label: string, kind: NodeKind, x: number, y: number) => ({
    id,
    label,
    kind,
    x,
    y,
    cluster: 0,
  });
  const edge = (id: number, source: number, target: number, kind: EdgeKind) => ({
    id,
    source,
    target,
    kind,
  });
  return {
    nodes: [
      node(0, "placeOrder", "function", 0, 0),
      node(1, "create_order", "function", 10, 0),
      node(2, "Order", "class", 20, 0),
      node(3, "orders", "table", 30, 0),
    ],
    edges: [edge(0, 0, 1, "http-call"), edge(1, 1, 2, "orm-access"), edge(2, 2, 3, "queries")],
    clusters: [{ id: 0, label: "demo" }],
  } as unknown as Scene;
}

/**
 * A hub with `spokes` dependents, plus a long chain of unrelated nodes so the
 * graph is too large to be labelled in full.
 */
function hubScene(spokes: number, chain = 60): Scene {
  const nodes = [{ id: 0, label: "ProjectMember", kind: "class", x: 0, y: 0, cluster: 0 }];
  const edges: { id: number; source: number; target: number; kind: string }[] = [];
  let id = 1;
  let edgeId = 0;
  for (let i = 0; i < spokes; i += 1) {
    nodes.push({ id, label: `user_${i}`, kind: "function", x: i, y: 1, cluster: 0 });
    edges.push({ id: edgeId++, source: id, target: 0, kind: "orm-access" });
    id += 1;
  }
  for (let i = 0; i < chain; i += 1) {
    nodes.push({ id, label: `chain_${i}`, kind: "function", x: i, y: 2, cluster: 1 });
    if (i > 0) {
      edges.push({ id: edgeId++, source: id - 1, target: id, kind: "call" });
    }
    id += 1;
  }
  return { nodes, edges, clusters: [] } as unknown as Scene;
}

const ctx = (over: Partial<ReduceContext> = {}): ReduceContext => ({
  view: {},
  forced: new Set(),
  hover: null,
  ...over,
});

describe("direction: every relationship is drawn with an arrowhead", () => {
  it("draws every edge with the arrow program by default", () => {
    expect(SIGMA_SETTINGS.defaultEdgeType).toBe("arrow");
  });

  it("uses a head larger than Sigma's default (2.5 × 2) so thin edges show it", () => {
    expect(ARROW_HEAD.lengthToThicknessRatio).toBeGreaterThan(2.5);
    expect(ARROW_HEAD.widenessToThicknessRatio).toBeGreaterThan(2);
  });

  it("builds a directed graph, so the head is at the target the Rust edge names", () => {
    const { graph } = buildGraph(readmeScene());
    expect(graph.type).toBe("directed");
    expect(graph.source("e0")).toBe("0");
    expect(graph.target("e0")).toBe("1");
  });
});

describe("label policy", () => {
  it("labels every part of the README example", () => {
    const { graph } = buildGraph(readmeScene());
    const visible = visibleNodeKeys(graph, {});
    const forced = forcedLabelKeys({ graph, visible, view: {} });
    expect([...forced].sort()).toEqual(["0", "1", "2", "3"]);
  });

  it("labels a small graph in full, but not its hidden nodes", () => {
    const { graph } = buildGraph(readmeScene());
    const view = { hiddenNodeKinds: new Set(["table"]) };
    const visible = visibleNodeKeys(graph, view);
    expect(visible.has("3")).toBe(false);
    expect(forcedLabelKeys({ graph, visible, view }).has("3")).toBe(false);
  });

  it("labels a selected hub and every immediate neighbour on a large graph", () => {
    const { graph } = buildGraph(hubScene(120));
    const visible = visibleNodeKeys(graph, {});
    expect(visible.size).toBeGreaterThan(LABEL_ALL_UP_TO);
    const view = { selectedNode: "0" };
    const forced = forcedLabelKeys({ graph, visible, view });
    expect(forced.has("0")).toBe(true);
    for (let i = 1; i <= 120; i += 1) {
      expect(forced.has(String(i))).toBe(true);
    }
    // Not the whole map: the unrelated chain is left to Sigma's label grid,
    // except its landmarks.
    expect(forced.size).toBeLessThan(visible.size);
  });

  it("labels the hovered node and its neighbours", () => {
    const { graph } = buildGraph(hubScene(5));
    const visible = visibleNodeKeys(graph, {});
    // Nodes 6..65 are the chain; 30 sits between 29 and 31.
    const forced = forcedLabelKeys({ graph, visible, view: {}, hovered: "30" });
    expect(forced.has("30")).toBe(true);
    expect(forced.has("29")).toBe(true);
    expect(forced.has("31")).toBe(true);
    expect(forced.has("45")).toBe(false);
  });

  it("always labels the endpoints of the result on screen", () => {
    const { graph } = buildGraph(hubScene(5));
    const visible = visibleNodeKeys(graph, {});
    const forced = forcedLabelKeys({ graph, visible, view: { endpoints: new Set(["40", "65"]) } });
    expect(forced.has("40")).toBe(true);
    expect(forced.has("65")).toBe(true);
  });

  it("names the best-connected nodes as landmarks, deterministically", () => {
    const { graph } = buildGraph(hubScene(50));
    const visible = visibleNodeKeys(graph, {});
    const landmarks = landmarkKeys(graph, visible);
    expect(landmarks).toHaveLength(LANDMARK_LABELS);
    expect(landmarks[0]).toBe("0");
    expect(landmarkKeys(graph, visible)).toEqual(landmarks);
  });

  it("does not stack landmark labels on nodes the layout packs together", () => {
    // Three hubs at one spot (as Plane's models are) and one far away.
    const nodes = [
      { id: 0, label: "Project", kind: "class", x: 0, y: 0, cluster: 0 },
      { id: 1, label: "Issue", kind: "class", x: 0.1, y: 0, cluster: 0 },
      { id: 2, label: "User", kind: "class", x: 0, y: 0.1, cluster: 0 },
      { id: 3, label: "far_hub", kind: "function", x: 100, y: 100, cluster: 1 },
    ];
    const edges: { id: number; source: number; target: number; kind: string }[] = [];
    let id = 4;
    let e = 0;
    for (const hub of [0, 1, 2, 3]) {
      for (let i = 0; i < 5 - hub; i += 1) {
        nodes.push({ id, label: `n${id}`, kind: "function", x: 50 + id, y: 50, cluster: 2 });
        edges.push({ id: e++, source: id, target: hub, kind: "call" });
        id += 1;
      }
    }
    const { graph } = buildGraph({ nodes, edges, clusters: [] } as unknown as Scene);
    const landmarks = landmarkKeys(graph, visibleNodeKeys(graph, {}), 3);
    expect(landmarks).toContain("0");
    expect(landmarks).not.toContain("1");
    expect(landmarks).not.toContain("2");
    expect(landmarks).toContain("3");
  });

  it("labels a small emphasised set in full", () => {
    const { graph } = buildGraph(hubScene(50));
    const visible = visibleNodeKeys(graph, {});
    const highlight = { nodes: new Set(["60", "61", "62"]), edges: new Set<string>() };
    const forced = forcedLabelKeys({ graph, visible, view: { highlight } });
    expect(forced.has("61")).toBe(true);
  });
});

describe("emphasis and hover", () => {
  const data = { label: "x", kind: "function", color: "#123456", cluster: 0, size: 3 };

  it("hides a node the view hides, by kind, cluster or style", () => {
    expect(isNodeHidden("1", data, { hiddenNodeKinds: new Set(["function"]) })).toBe(true);
    expect(isNodeHidden("1", data, { hiddenClusters: new Set([0]) })).toBe(true);
    expect(isNodeHidden("1", data, { nodeStyle: () => ({ hidden: true }) })).toBe(true);
    expect(reduceNode("1", data, ctx({ view: { nodeStyle: () => ({ hidden: true }) } }))["hidden"]).toBe(true);
  });

  it("fades and unlabels what the highlight leaves out", () => {
    const view = { highlight: { nodes: new Set(["2"]), edges: new Set<string>() } };
    const out = reduceNode("1", data, ctx({ view, forced: new Set(["1"]) }));
    expect(out["color"]).toBe(FADED_NODE);
    expect(out["label"]).toBe("");
    expect(out["forceLabel"]).toBe(false);
  });

  it("never fades the selected node", () => {
    const view = { selectedNode: "1", highlight: { nodes: new Set(["2"]), edges: new Set<string>() } };
    const out = reduceNode("1", data, ctx({ view }));
    expect(out["color"]).not.toBe(FADED_NODE);
    expect(out["label"]).toBe("x");
    expect(out["forceLabel"]).toBe(true);
    expect(out["highlighted"]).toBe(true);
  });

  it("on hover, emphasises the neighbourhood and fades the rest", () => {
    const { graph } = buildGraph(readmeScene());
    const visible = visibleNodeKeys(graph, {});
    const hood = neighbourhood(graph, "1", visible);
    expect([...hood.nodes].sort()).toEqual(["0", "1", "2"]);
    expect([...hood.edges].sort()).toEqual(["e0", "e1"]);
    const hover = { centre: "1", ...hood };
    expect(reduceNode("3", data, ctx({ hover }))["color"]).toBe(FADED_NODE);
    expect(reduceNode("2", data, ctx({ hover }))["color"]).toBe("#123456");
    expect(reduceNode("1", data, ctx({ hover }))["forceLabel"]).toBe(true);
    expect(reduceEdge("e2", { color: "#fff", size: 1 }, ctx({ hover }))["color"]).toBe(FADED_EDGE);
    expect(Number(reduceEdge("e1", { color: "#fff", size: 0.7 }, ctx({ hover }))["size"])).toBeGreaterThanOrEqual(1.8);
  });

  it("leaves hidden neighbours and hidden connection kinds out of a neighbourhood", () => {
    const { graph } = buildGraph(readmeScene());
    const view = { hiddenEdgeKinds: new Set(["http-call"]) };
    const hood = neighbourhood(graph, "1", visibleNodeKeys(graph, view), view);
    expect(hood.nodes.has("0")).toBe(false);
    expect(hood.nodes.has("2")).toBe(true);
  });

  it("thickens the selected and the hovered edge", () => {
    expect(reduceEdge("e1", { size: 0.7 }, ctx({ view: { selectedEdge: "e1" } }))["size"]).toBe(3);
    expect(reduceEdge("e1", { size: 0.7 }, ctx({ hoveredEdge: "e1" }))["size"]).toBe(3);
    expect(reduceEdge("e1", { size: 0.7, kind: "call" }, ctx({ view: { hiddenEdgeKinds: new Set(["call"]) } }))["hidden"]).toBe(true);
  });
});

describe("framing moves the camera, never a node", () => {
  it("centres on the points and zooms to fit the larger extent", () => {
    const frame = frameFor(
      [
        { x: 0.2, y: 0.4 },
        { x: 0.4, y: 0.6 },
      ],
      { width: 1, height: 1 },
      { padding: 1 },
    );
    expect(frame?.x).toBeCloseTo(0.3);
    expect(frame?.y).toBeCloseTo(0.5);
    expect(frame?.ratio).toBeCloseTo(0.2);
  });

  it("accounts for a wide viewport, which shows more width at ratio 1", () => {
    const wide = frameFor([{ x: 0, y: 0 }, { x: 1, y: 0.1 }], { width: 2, height: 1 }, { padding: 1 });
    expect(wide?.ratio).toBeCloseTo(0.5);
  });

  it("bounds the ratio for a single node, and returns null for nothing", () => {
    expect(frameFor([{ x: 0.5, y: 0.5 }], { width: 1, height: 1 }, { minRatio: 0.1 })?.ratio).toBe(0.1);
    expect(frameFor([], { width: 1, height: 1 })).toBeNull();
    expect(frameFor([{ x: Number.NaN, y: 0 }], { width: 1, height: 1 })).toBeNull();
  });

  it("fits a renderer on its visible nodes only", () => {
    const { graph } = buildGraph(readmeScene());
    const display: Record<string, { x: number; y: number; hidden?: boolean }> = {
      "0": { x: 0, y: 0 },
      "1": { x: 0.5, y: 0 },
      "2": { x: 0.5, y: 0.5 },
      "3": { x: 5, y: 5, hidden: true },
    };
    const calls: unknown[] = [];
    const renderer: FramableRenderer = {
      getGraph: () => graph,
      getNodeDisplayData: (key) => display[key],
      getDimensions: () => ({ width: 800, height: 800 }),
      viewportToFramedGraph: (p) => ({ x: p.x / 800, y: 1 - p.y / 800 }),
      getCamera: () => ({
        animate: (state) => calls.push(["animate", state]),
        setState: (state) => calls.push(["set", state]),
      }),
    };
    const frame = fitRenderer(renderer, null, { duration: 0, padding: 1 });
    expect(frame).toEqual({ x: 0.25, y: 0.25, ratio: 0.5 });
    expect(calls).toEqual([["set", frame]]);
    // The coordinates the renderer drew from are untouched.
    expect(graph.getNodeAttribute("3", "x")).toBe(30);
    fitRenderer(renderer, ["0", "1"], { duration: 200, padding: 1 });
    expect(calls[1]).toEqual(["animate", { x: 0.25, y: 0, ratio: 0.5 }]);
  });
});

describe("the emphasised label", () => {
  it("draws a hovered or selected label as light text on a dark box", () => {
    const fills: unknown[] = [];
    const texts: [string, unknown][] = [];
    const context: LabelContext = {
      font: "",
      fillStyle: "",
      strokeStyle: "",
      lineWidth: 0,
      beginPath: () => undefined,
      moveTo: () => undefined,
      lineTo: () => undefined,
      arc: () => undefined,
      closePath: () => undefined,
      fill() {
        fills.push(this.fillStyle);
      },
      stroke: () => undefined,
      measureText: (t) => ({ width: t.length * 6 }),
      fillText(t) {
        texts.push([t, this.fillStyle]);
      },
    };
    const settings = { labelSize: 11, labelFont: "sans-serif", labelWeight: "normal", labelColor: { color: "#c8ccd4" } };
    drawNodeHover(context, { x: 10, y: 10, size: 4, label: "ProjectMember" }, settings);
    expect(fills).toEqual([HOVER_BOX]);
    expect(texts).toEqual([["ProjectMember", "#c8ccd4"]]);
    // Without a label, only the disc is drawn.
    texts.length = 0;
    drawNodeHover(context, { x: 10, y: 10, size: 4, label: null }, settings);
    expect(texts).toEqual([]);
  });
});

describe("labels that do not overprint", () => {
  const settings = { labelSize: 11, labelFont: "sans-serif", labelWeight: "normal", labelColor: { color: "#c8ccd4" } };
  const fake = () => {
    const drawn: string[] = [];
    return {
      drawn,
      context: {
        font: "",
        fillStyle: "" as unknown,
        measureText: (t: string) => ({ width: t.length * 6 }),
        fillText: (t: string) => {
          drawn.push(t);
        },
      },
    };
  };

  it("skips a label that would overlap one already drawn in the frame", () => {
    const board: LabelBoard = { boxes: [] };
    const draw = createLabelDrawer(board);
    const { drawn, context } = fake();
    draw(context, { x: 100, y: 100, size: 4, label: "ProjectMember" }, settings);
    draw(context, { x: 104, y: 102, size: 4, label: "ProjectMemberInvite" }, settings);
    draw(context, { x: 100, y: 140, size: 4, label: "Workspace" }, settings);
    expect(drawn).toEqual(["ProjectMember", "Workspace"]);
    // A new frame (Sigma's beforeRender) clears the board: zooming in that
    // separates the two nodes brings the second label back.
    board.boxes.length = 0;
    draw(context, { x: 104, y: 102, size: 4, label: "ProjectMemberInvite" }, settings);
    expect(drawn).toEqual(["ProjectMember", "Workspace", "ProjectMemberInvite"]);
  });

  it("draws only the forced labels while something is selected", () => {
    const view = { selectedNode: "9" };
    const plain = { label: "other", kind: "function", color: "#123456", cluster: 0 };
    const unforced = reduceNode("1", plain, ctx({ view, labelsOnlyForced: true }));
    expect(unforced["label"]).toBe("");
    const neighbour = reduceNode("2", plain, ctx({ view, forced: new Set(["2"]), labelsOnlyForced: true }));
    expect(neighbour["label"]).toBe("other");
    expect(neighbour["forceLabel"]).toBe(true);
    const selected = reduceNode("9", plain, ctx({ view, labelsOnlyForced: true }));
    expect(selected["label"]).toBe("other");
    // Without a selection, Sigma's own grid still labels the rest.
    expect(reduceNode("1", plain, ctx({}))["label"]).toBe("other");
  });
});
