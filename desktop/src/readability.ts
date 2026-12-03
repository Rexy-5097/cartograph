/**
 * Graph readability: what the renderer emphasises, labels and frames.
 *
 * Everything here is *presentation over the graph already loaded*. It never
 * adds, removes or moves a node or an edge, and it never touches a
 * coordinate: the camera is moved to look at the Rust layout, the layout is
 * not changed to suit the camera (ADR-0001, ADR-0006, ADR-0015).
 *
 * It lives in its own module, free of Sigma, so the rules can be tested in
 * Node: Sigma needs WebGL, and a rule that can only be checked by looking at
 * a canvas is a rule nobody checks.
 *
 * # The label policy
 *
 * Sigma draws a label only for a node whose drawn size passes a threshold and
 * that wins its cell of the label grid. On a small graph that leaves most
 * nodes unnamed; on a large one it names whatever happens to win. The policy
 * below *forces* the labels a reader needs to orient, and leaves the rest to
 * Sigma's grid:
 *
 * - a small visible graph is labelled in full;
 * - the selected node, the hovered node, and the immediate neighbours of each;
 * - the endpoints of the result on screen (a trace's start and ends, an
 *   impact target);
 * - a small emphasised set (a trace, a neighbourhood), in full;
 * - the best-connected visible nodes, so a large map has landmarks.
 *
 * A node that is faded is never labelled: a label is emphasis.
 */

import type Graph from "graphology";

/** What a view may do to the drawing without changing the graph. */
export interface GraphViewOptions {
  /** Node kinds not drawn. */
  hiddenNodeKinds?: ReadonlySet<string>;
  /** Edge kinds not drawn. */
  hiddenEdgeKinds?: ReadonlySet<string>;
  /** Clusters not drawn. */
  hiddenClusters?: ReadonlySet<number>;
  /**
   * Graphology keys to emphasise (`"12"` for a node, `"e7"` for an edge);
   * everything else is faded. `null` for no emphasis.
   */
  highlight?: { nodes: ReadonlySet<string>; edges: ReadonlySet<string> } | null;
  /** The selected node's key, drawn highlighted with its label. */
  selectedNode?: string | null;
  /** The selected edge's key, drawn thicker. */
  selectedEdge?: string | null;
  /** A node colour from its kind, replacing the cluster colour, or none. */
  colorForKind?: ((kind: string) => string) | null;
  /**
   * Per-node presentation from its key: hide it, or recolour it. Applied
   * before emphasis, so a faded node stays faded whatever its colour.
   */
  nodeStyle?: ((key: string) => { hidden?: boolean; color?: string | undefined }) | null;
  /**
   * Nodes that end the result on screen — a trace's start and ends, an
   * impact target. Always labelled.
   */
  endpoints?: ReadonlySet<string> | null;
  /** A reader's name for a relationship kind, for the hover readout. */
  edgeKindLabel?: ((kind: string) => string) | null;
  /** A reader's name for a node kind, for the hover readout. */
  nodeKindLabel?: ((kind: string) => string) | null;
}

/** The colour of a node that is drawn but not emphasised. */
export const FADED_NODE = "#2b3038";
/** The colour of an edge that is drawn but not emphasised. */
export const FADED_EDGE = "#23272e";

/** A visible graph this small is labelled in full. */
export const LABEL_ALL_UP_TO = 40;
/** An emphasised set this small is labelled in full. */
export const LABEL_HIGHLIGHT_UP_TO = 40;
/** How many of the best-connected visible nodes are labelled as landmarks. */
export const LANDMARK_LABELS = 10;

type Attributes = Record<string, unknown>;

/** Whether the view hides a node. The single rule the reducer and the fit share. */
export function isNodeHidden(key: string, data: Attributes, view: GraphViewOptions): boolean {
  const kind = String(data["kind"] ?? "");
  if (view.hiddenNodeKinds?.has(kind) === true) {
    return true;
  }
  if (view.hiddenClusters?.has(Number(data["cluster"])) === true) {
    return true;
  }
  return view.nodeStyle?.(key).hidden === true;
}

/** Whether the view hides an edge by its kind. */
export function isEdgeHidden(data: Attributes, view: GraphViewOptions): boolean {
  return view.hiddenEdgeKinds?.has(String(data["kind"] ?? "")) === true;
}

/** The keys of every node the view leaves visible. */
export function visibleNodeKeys(graph: Graph, view: GraphViewOptions | undefined): Set<string> {
  const out = new Set<string>();
  graph.forEachNode((key, data) => {
    if (view === undefined || !isNodeHidden(key, data, view)) {
      out.add(key);
    }
  });
  return out;
}

/**
 * A node and its immediate neighbours in both directions, with the edges
 * between them that are drawn: what a hover or a selection is about.
 */
export function neighbourhood(
  graph: Graph,
  key: string,
  visible: ReadonlySet<string> | null = null,
  view: GraphViewOptions | undefined = undefined,
): { nodes: Set<string>; edges: Set<string> } {
  const nodes = new Set<string>();
  const edges = new Set<string>();
  if (!graph.hasNode(key)) {
    return { nodes, edges };
  }
  nodes.add(key);
  graph.forEachEdge(key, (edge, data, source, target) => {
    const other = source === key ? target : source;
    if (visible !== null && !visible.has(other)) {
      return;
    }
    if (view !== undefined && isEdgeHidden(data, view)) {
      return;
    }
    nodes.add(other);
    edges.add(edge);
  });
  return { nodes, edges };
}

/** Landmarks closer than this share of the graph's extent are not both labelled. */
export const LANDMARK_SEPARATION = 0.05;

/**
 * The best-connected visible nodes, most connections first, ties by label
 * then key so the choice is deterministic.
 *
 * A candidate closer than `separation` (a share of the graph's extent, in
 * the Rust layout's own coordinates) to a landmark already chosen is
 * skipped: the layout packs related nodes tightly, and ten labels drawn at
 * one spot read as none. The positions are only read, never changed.
 */
export function landmarkKeys(
  graph: Graph,
  visible: ReadonlySet<string>,
  count = LANDMARK_LABELS,
  separation = LANDMARK_SEPARATION,
): string[] {
  const ranked: { key: string; degree: number; label: string; x: number; y: number }[] = [];
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const key of visible) {
    if (!graph.hasNode(key)) {
      continue;
    }
    const x = Number(graph.getNodeAttribute(key, "x"));
    const y = Number(graph.getNodeAttribute(key, "y"));
    minX = Math.min(minX, x);
    maxX = Math.max(maxX, x);
    minY = Math.min(minY, y);
    maxY = Math.max(maxY, y);
    ranked.push({
      key,
      degree: graph.degree(key),
      label: String(graph.getNodeAttribute(key, "label") ?? key),
      x,
      y,
    });
  }
  ranked.sort(
    (a, b) => b.degree - a.degree || a.label.localeCompare(b.label) || a.key.localeCompare(b.key),
  );
  const extent = Math.max(maxX - minX, maxY - minY);
  const gap = Number.isFinite(extent) ? extent * separation : 0;
  const chosen: typeof ranked = [];
  for (const entry of ranked) {
    if (chosen.length >= count || entry.degree === 0) {
      break;
    }
    if (chosen.some((c) => Math.hypot(c.x - entry.x, c.y - entry.y) < gap)) {
      continue;
    }
    chosen.push(entry);
  }
  return chosen.map((entry) => entry.key);
}

/** The labels the policy forces. See the module note. */
export function forcedLabelKeys(input: {
  graph: Graph;
  visible: ReadonlySet<string>;
  view?: GraphViewOptions | undefined;
  hovered?: string | null;
}): Set<string> {
  const { graph, visible, view, hovered = null } = input;
  const out = new Set<string>();
  if (visible.size <= LABEL_ALL_UP_TO) {
    for (const key of visible) {
      out.add(key);
    }
    return out;
  }
  const add = (key: string | null | undefined) => {
    if (key !== null && key !== undefined && visible.has(key)) {
      out.add(key);
    }
  };
  for (const key of landmarkKeys(graph, visible)) {
    add(key);
  }
  const highlight = view?.highlight ?? null;
  if (highlight !== null && highlight.nodes.size <= LABEL_HIGHLIGHT_UP_TO) {
    for (const key of highlight.nodes) {
      add(key);
    }
  }
  for (const key of view?.endpoints ?? []) {
    add(key);
  }
  for (const centre of [view?.selectedNode ?? null, hovered]) {
    if (centre === null) {
      continue;
    }
    for (const key of neighbourhood(graph, centre, visible, view).nodes) {
      add(key);
    }
  }
  return out;
}

/** What one draw of the graph knows besides the view: the derived sets. */
export interface ReduceContext {
  view: GraphViewOptions;
  /** Labels the policy forces. */
  forced: ReadonlySet<string>;
  /** The hovered node's neighbourhood, or `null` when nothing is hovered. */
  hover: { centre: string; nodes: ReadonlySet<string>; edges: ReadonlySet<string> } | null;
  /** The hovered edge's key, drawn thicker. */
  hoveredEdge?: string | null;
  /**
   * Draw only the labels the policy forces. Set while a node is selected or
   * hovered, so the names on screen are the ones the reader is looking at
   * rather than whichever nodes won Sigma's label grid.
   */
  labelsOnlyForced?: boolean;
}

/**
 * A node's drawn attributes under the view.
 *
 * Emphasis comes from the hover first (a reader pointing at something wants
 * to see what it touches), then from the view's highlight. The selected node
 * is never faded: it is what the inspector is talking about.
 */
export function reduceNode(key: string, data: Attributes, ctx: ReduceContext): Attributes {
  const { view, forced, hover } = ctx;
  if (isNodeHidden(key, data, view)) {
    return { ...data, hidden: true };
  }
  const out: Attributes = { ...data };
  const kind = String(data["kind"] ?? "");
  if (view.colorForKind != null) {
    out["color"] = view.colorForKind(kind);
  }
  const style = view.nodeStyle?.(key);
  if (style?.color !== undefined) {
    out["color"] = style.color;
  }
  const highlight = view.highlight ?? null;
  const selected = key === (view.selectedNode ?? null);
  const emphasised =
    selected ||
    (hover !== null ? hover.nodes.has(key) : highlight === null || highlight.nodes.has(key));
  if (!emphasised) {
    out["color"] = FADED_NODE;
    out["label"] = "";
    out["forceLabel"] = false;
    out["zIndex"] = 0;
    return out;
  }
  if (hover !== null || highlight !== null) {
    out["zIndex"] = 1;
  }
  if (forced.has(key)) {
    out["forceLabel"] = true;
  } else if (ctx.labelsOnlyForced === true && !selected && key !== hover?.centre) {
    out["label"] = "";
  }
  if (hover !== null && key === hover.centre) {
    out["forceLabel"] = true;
    out["highlighted"] = true;
    out["zIndex"] = 2;
  }
  if (selected) {
    out["highlighted"] = true;
    out["forceLabel"] = true;
    out["zIndex"] = 3;
  }
  return out;
}

/** An edge's drawn attributes under the view. */
export function reduceEdge(key: string, data: Attributes, ctx: ReduceContext): Attributes {
  const { view, hover, hoveredEdge = null } = ctx;
  if (isEdgeHidden(data, view)) {
    return { ...data, hidden: true };
  }
  const out: Attributes = { ...data };
  const highlight = view.highlight ?? null;
  const emphasised =
    hover !== null ? hover.edges.has(key) : highlight === null || highlight.edges.has(key);
  const size = Number(data["size"] ?? 1);
  if (!emphasised) {
    out["color"] = FADED_EDGE;
    out["zIndex"] = 0;
  } else if (hover !== null || highlight !== null) {
    out["size"] = Math.max(size, 1.8);
    out["zIndex"] = 1;
  }
  if (key === (view.selectedEdge ?? null) || key === hoveredEdge) {
    out["size"] = Math.max(size, 3);
    out["zIndex"] = 2;
  }
  return out;
}

// ── Framing ────────────────────────────────────────────────────────────

/** A camera state: where it looks and how far out it is. */
export interface Frame {
  x: number;
  y: number;
  ratio: number;
}

/** How a frame is padded and bounded. */
export interface FrameOptions {
  /** Room around the nodes, as a multiple of their extent. */
  padding?: number;
  /** The closest the camera goes, so one node is not drawn screen-sized. */
  minRatio?: number;
  /** The furthest the camera goes. */
  maxRatio?: number;
}

/**
 * The camera state that shows every point.
 *
 * `points` are in Sigma's framed-graph space (what `getNodeDisplayData`
 * returns); `visibleAtRatioOne` is how much of that space the viewport shows
 * at ratio 1, so a wide viewport frames a wide set without over-zooming. The
 * camera moves; the points do not.
 */
export function frameFor(
  points: readonly { x: number; y: number }[],
  visibleAtRatioOne: { width: number; height: number },
  options: FrameOptions = {},
): Frame | null {
  const { padding = 1.2, minRatio = 0.08, maxRatio = 2 } = options;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const point of points) {
    if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) {
      continue;
    }
    minX = Math.min(minX, point.x);
    maxX = Math.max(maxX, point.x);
    minY = Math.min(minY, point.y);
    maxY = Math.max(maxY, point.y);
  }
  if (!Number.isFinite(minX)) {
    return null;
  }
  const width = visibleAtRatioOne.width > 0 ? visibleAtRatioOne.width : 1;
  const height = visibleAtRatioOne.height > 0 ? visibleAtRatioOne.height : 1;
  const needed = Math.max((maxX - minX) / width, (maxY - minY) / height) * padding;
  return {
    x: (minX + maxX) / 2,
    y: (minY + maxY) / 2,
    ratio: Math.min(maxRatio, Math.max(minRatio, needed)),
  };
}

/** The part of a Sigma instance the fit needs; structural, so tests can fake it. */
export interface FramableRenderer {
  getGraph(): Graph;
  getNodeDisplayData(key: string): { x: number; y: number; hidden?: boolean } | undefined;
  getDimensions(): { width: number; height: number };
  viewportToFramedGraph(
    point: { x: number; y: number },
    override?: { cameraState?: { x: number; y: number; ratio: number; angle: number } },
  ): { x: number; y: number };
  getCamera(): {
    animate(state: Partial<Frame>, options?: { duration?: number }): unknown;
    setState(state: Partial<Frame>): unknown;
  };
}

/**
 * Frames the camera on `keys`, or on every visible node when none are given.
 * Returns the frame used, or `null` when there was nothing to frame.
 */
export function fitRenderer(
  renderer: FramableRenderer,
  keys?: Iterable<string> | null,
  options: FrameOptions & { duration?: number } = {},
): Frame | null {
  const points: { x: number; y: number }[] = [];
  const consider = (key: string) => {
    const data = renderer.getNodeDisplayData(key);
    if (data !== undefined && data.hidden !== true) {
      points.push(data);
    }
  };
  if (keys === undefined || keys === null) {
    renderer.getGraph().forEachNode((key) => consider(key));
  } else {
    for (const key of keys) {
      consider(key);
    }
  }
  const { width, height } = renderer.getDimensions();
  let visible = { width: 1, height: 1 };
  if (width > 0 && height > 0) {
    const camera = { x: 0.5, y: 0.5, ratio: 1, angle: 0 };
    const a = renderer.viewportToFramedGraph({ x: 0, y: 0 }, { cameraState: camera });
    const b = renderer.viewportToFramedGraph({ x: width, y: height }, { cameraState: camera });
    visible = { width: Math.abs(b.x - a.x), height: Math.abs(b.y - a.y) };
  }
  const frame = frameFor(points, visible, options);
  if (frame === null) {
    return null;
  }
  const { duration = 300 } = options;
  if (duration <= 0) {
    renderer.getCamera().setState(frame);
  } else {
    void renderer.getCamera().animate(frame, { duration });
  }
  return frame;
}

// ── The emphasised label ───────────────────────────────────────────────

/** The box behind a hovered or selected node's label, and its border. */
export const HOVER_BOX = "#1a1a1a";
export const HOVER_BORDER = "rgba(237, 223, 238, 0.45)";

/** The part of a canvas context the label box draws with. */
export interface LabelContext {
  font: string;
  fillStyle: unknown;
  strokeStyle: unknown;
  lineWidth: number;
  beginPath(): void;
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  arc(x: number, y: number, r: number, start: number, end: number): void;
  closePath(): void;
  fill(): void;
  stroke(): void;
  measureText(text: string): { width: number };
  fillText(text: string, x: number, y: number): void;
}

/**
 * Draws a hovered or selected node's label on a dark box.
 *
 * Sigma's default (`drawDiscNodeHover`) fills the box white and then draws
 * the label in the label colour, which on this dark canvas is light grey: a
 * selected node's name became the one label nobody could read. Same shape
 * and placement as Sigma's, dark fill, light text.
 */
export function drawNodeHover(
  context: LabelContext,
  data: { x: number; y: number; size: number; label?: string | null },
  settings: { labelSize: number; labelFont: string; labelWeight: string; labelColor: { color?: string } },
): void {
  const size = settings.labelSize;
  const padding = 3;
  context.font = `${settings.labelWeight} ${size}px ${settings.labelFont}`;
  context.fillStyle = HOVER_BOX;
  context.strokeStyle = HOVER_BORDER;
  context.lineWidth = 1;
  const label = typeof data.label === "string" ? data.label : "";
  const radius = Math.max(data.size, size / 2) + padding;
  context.beginPath();
  if (label !== "") {
    const boxWidth = Math.round(context.measureText(label).width + 5);
    const boxHeight = Math.round(size + 2 * padding);
    const half = boxHeight / 2;
    const angle = Math.asin(Math.min(1, half / radius));
    const dx = Math.sqrt(Math.abs(radius ** 2 - half ** 2));
    context.moveTo(data.x + dx, data.y + half);
    context.lineTo(data.x + radius + boxWidth, data.y + half);
    context.lineTo(data.x + radius + boxWidth, data.y - half);
    context.lineTo(data.x + dx, data.y - half);
    context.arc(data.x, data.y, radius, angle, -angle);
  } else {
    context.arc(data.x, data.y, radius, 0, Math.PI * 2);
  }
  context.closePath();
  context.fill();
  context.stroke();
  if (label !== "") {
    context.fillStyle = settings.labelColor.color ?? "#c8ccd4";
    context.fillText(label, data.x + data.size + 3, data.y + size / 3);
  }
}

// ── Labels that do not overprint each other ────────────────────────────

/** The label boxes drawn so far in the current frame. */
export interface LabelBoard {
  boxes: { x1: number; y1: number; x2: number; y2: number }[];
}

/**
 * A label drawer that skips a label whose box would overlap one already
 * drawn in the same frame. The board is cleared before every render (Sigma's
 * `beforeRender`), so zooming in — which spreads nodes apart on screen —
 * brings the skipped labels back. A name skipped on the map is still in the
 * inspector's lists; nothing is removed from the data.
 *
 * Sigma's own drawer puts every forced label on the canvas regardless, and a
 * hub's two hundred neighbours then print into one unreadable smear.
 */
export function createLabelDrawer(board: LabelBoard) {
  return (
    context: Pick<LabelContext, "font" | "fillStyle" | "measureText" | "fillText">,
    data: { x: number; y: number; size: number; label?: string | null },
    settings: { labelSize: number; labelFont: string; labelWeight: string; labelColor: { color?: string } },
  ): void => {
    const label = typeof data.label === "string" ? data.label : "";
    if (label === "") {
      return;
    }
    const size = settings.labelSize;
    context.font = `${settings.labelWeight} ${size}px ${settings.labelFont}`;
    const x = data.x + data.size + 3;
    const y = data.y + size / 3;
    const box = { x1: x - 2, y1: y - size, x2: x + context.measureText(label).width + 2, y2: y + 3 };
    if (board.boxes.some((b) => box.x1 < b.x2 && box.x2 > b.x1 && box.y1 < b.y2 && box.y2 > b.y1)) {
      return;
    }
    board.boxes.push(box);
    context.fillStyle = settings.labelColor.color ?? "#c8ccd4";
    context.fillText(label, x, y);
  };
}
