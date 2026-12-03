/**
 * The Sigma surface.
 *
 * Sigma is a *renderer*: it receives a Graphology graph whose coordinates came
 * from Rust and draws it. It computes no layout, and this component does not
 * either — there is no `forceAtlas2`, no `random` layout, no coordinate
 * assignment anywhere in this file. That is what ADR-0006 means by keeping the
 * renderer swap contained. Framing the graph moves the *camera*; it never
 * moves a node.
 *
 * # Why the graph is built outside React's render
 *
 * Building a 10,000-node Graphology graph and constructing a Sigma instance
 * are both expensive, and neither may happen on a re-render. So:
 *
 * - the graph is memoised on the `scene` object identity, so a state change
 *   that does not replace the scene rebuilds nothing;
 * - Sigma is created once per container and *reused*: a new scene calls
 *   `graph.clear()` and repopulates rather than tearing the renderer down,
 *   because constructing a WebGL context per analysis is both slow and a way
 *   to leak contexts until the driver refuses to give out more.
 *
 * The Sigma instance is kept in a ref rather than in state: it is not data the
 * view renders from, and putting it in state would re-render the tree every
 * time it changed.
 *
 * # What every caller gets, and what only a `view` gets
 *
 * Every caller (the desktop window and the browser explorer) gets arrowheads,
 * a graph framed on its nodes when a scene arrives, and a hover readout for
 * nodes and relationships. Only a caller that passes `view` gets reducers:
 * filtering, emphasis, the label policy and the hover neighbourhood
 * (`readability.ts`). The desktop passes none, so its node and edge colours,
 * sizes and labels are what they were.
 */

import { type ReactElement, useEffect, useMemo, useRef, useState } from "react";
import Sigma from "sigma";
import { createEdgeArrowProgram } from "sigma/rendering";

import { applyBlastHighlight, clearBlastHighlight } from "./blast";
import { buildGraph, type BuildDiagnostics } from "./graph";
import {
  type FramableRenderer,
  type GraphViewOptions,
  type LabelBoard,
  type ReduceContext,
  createLabelDrawer,
  drawNodeHover,
  fitRenderer,
  forcedLabelKeys,
  neighbourhood,
  reduceEdge,
  reduceNode,
  visibleNodeKeys,
} from "./readability";
import type { BlastResult, Scene } from "./session";
import { ARROW_HEAD, SIGMA_SETTINGS } from "./sigmaSettings";

export type { GraphViewOptions };

/**
 * The edge programs: Sigma's arrow, with a head large enough to read on the
 * thin (0.7 px) structural edges. Sigma's default head is 2.5× the edge's
 * thickness, which on those edges is under two pixels: present, but not a
 * direction anyone can see.
 */
const EDGE_PROGRAMS = { arrow: createEdgeArrowProgram(ARROW_HEAD) };

interface Props {
  scene: Scene;
  /** Told what could not be drawn, so the surrounding page can say so. */
  onDiagnostics?: (diagnostics: BuildDiagnostics) => void;
  /**
   * An edge was clicked. The number is the Rust `EdgeId`.
   *
   * Selection state deliberately lives above this component: keeping it here
   * would put it inside the memo that owns the graph, and every selection
   * would risk rebuilding ten thousand nodes.
   */
  onSelectEdge?: (edge: number) => void;
  /** Clicking the background clears whatever was selected. */
  onClearSelection?: () => void;
  /** A node was clicked. The number is the Rust `NodeId`. */
  onSelectNode?: (node: number) => void;
  /**
   * The blast radius to paint, or `null` for none.
   *
   * A *derived view* of the same scene, not a different scene: it is applied
   * as attributes on the graph already loaded, so it never reaches the memo
   * that would rebuild ten thousand nodes.
   */
  blast?: BlastResult | null;
  /**
   * Optional view controls (the browser explorer). The desktop passes none,
   * and no reducer runs without them.
   *
   * Applied as Sigma reducers over the graph already loaded: hiding, fading
   * and recolouring never rebuild it, and never add or remove a node or edge.
   */
  view?: GraphViewOptions;
  /** Hands out the renderer, for camera controls. */
  onSigma?: (sigma: Sigma | null) => void;
}

// Re-exported so the benchmark and anything else that imported it from here
// keeps working; the values live in their own module so a Node test can read
// them without loading Sigma.
export { SIGMA_SETTINGS };

/** The Rust id inside a Graphology edge key (`e<EdgeId>`), or `null`. */
function edgeIdOf(key: string): number | null {
  const id = Number.parseInt(key.replace(/^e/, ""), 10);
  return Number.isFinite(id) ? id : null;
}

export default function GraphView({
  scene,
  onDiagnostics,
  onSelectEdge,
  onClearSelection,
  onSelectNode,
  blast = null,
  view,
  onSigma,
}: Props) {
  const container = useRef<HTMLDivElement | null>(null);
  const sigma = useRef<Sigma | null>(null);
  const [hovered, setHovered] = useState<string | null>(null);
  const [hoveredEdge, setHoveredEdge] = useState<string | null>(null);
  // Set when a scene is installed; the camera is framed once the view's
  // reducers have run, so it frames what is visible rather than everything.
  const pendingFit = useRef(true);
  // Label boxes drawn in the current frame; cleared before every render.
  const labelBoard = useRef<LabelBoard>({ boxes: [] });

  // Rebuilt only when the scene object itself changes. Selecting an edge does
  // not touch `scene`, so it cannot reach this memo — which is the property
  // that keeps selection off the 10,000-node rebuild path.
  const built = useMemo(() => buildGraph(scene), [scene]);

  // Sigma handlers are registered once, against a ref, so a changed callback
  // does not force the renderer to be rebuilt or the listeners re-bound.
  const handlers = useRef({ onSelectEdge, onClearSelection, onSelectNode });
  handlers.current = { onSelectEdge, onClearSelection, onSelectNode };

  useEffect(() => {
    onDiagnostics?.(built.diagnostics);
  }, [built, onDiagnostics]);

  useEffect(() => {
    const element = container.current;
    if (element === null) {
      return undefined;
    }

    if (sigma.current === null) {
      // A renderer that fails to initialise — no WebGL context, for instance —
      // must not take the window down with it. The caller still shows the
      // summary; the canvas area reports itself unavailable.
      try {
        sigma.current = new Sigma(built.graph, element, {
          ...SIGMA_SETTINGS,
          edgeProgramClasses: EDGE_PROGRAMS,
          // A dark box behind a hovered or selected label; see `drawNodeHover`.
          defaultDrawNodeHover: drawNodeHover,
        });
      } catch {
        return undefined;
      }
      const instance = sigma.current;
      instance.on("beforeRender", () => {
        labelBoard.current.boxes.length = 0;
      });
      instance.on("enterNode", ({ node }) => setHovered(node));
      instance.on("leaveNode", () => setHovered(null));
      instance.on("enterEdge", ({ edge }) => setHoveredEdge(edge));
      instance.on("leaveEdge", () => setHoveredEdge(null));
      instance.on("clickEdge", ({ edge }) => {
        // Graphology keys edges `e<EdgeId>`; recover the Rust id.
        const id = edgeIdOf(edge);
        if (id !== null) {
          handlers.current.onSelectEdge?.(id);
        }
      });
      instance.on("clickStage", () => handlers.current.onClearSelection?.());
      instance.on("clickNode", ({ node }) => {
        const id = Number.parseInt(node, 10);
        if (Number.isFinite(id)) {
          handlers.current.onSelectNode?.(id);
        }
      });
    } else {
      // Reuse: swap the data, keep the WebGL context.
      sigma.current.setGraph(built.graph);
    }
    // A hover on the previous graph names a node this one may not have.
    setHovered(null);
    setHoveredEdge(null);
    pendingFit.current = true;

    return undefined;
  }, [built]);

  // Paint or clear the blast radius on the graph already loaded.
  //
  // Keyed on `built` as well as `blast` so a replaced scene starts unpainted:
  // a highlight computed for the previous graph must not survive into a new
  // one, and the ids would silently still resolve if it did.
  useEffect(() => {
    if (blast === null) {
      clearBlastHighlight(built.graph);
    } else {
      applyBlastHighlight(built.graph, blast);
    }
    sigma.current?.refresh();
  }, [built, blast]);

  // What is visible, and the labels the policy forces. Recomputed when the
  // view or the hover changes, never when only the camera moves.
  const visible = useMemo(() => visibleNodeKeys(built.graph, view), [built, view]);
  const hover = useMemo(() => {
    if (view === undefined || hovered === null || !built.graph.hasNode(hovered)) {
      return null;
    }
    return { centre: hovered, ...neighbourhood(built.graph, hovered, visible, view) };
  }, [built, view, hovered, visible]);
  const drawLabel = useMemo(() => createLabelDrawer(labelBoard.current), []);
  const forced = useMemo(
    () => forcedLabelKeys({ graph: built.graph, visible, view, hovered }),
    [built, visible, view, hovered],
  );

  // The optional view. Skipped entirely when absent, so the desktop's node
  // and edge attributes are what the graph and the blast highlight set.
  useEffect(() => {
    const instance = sigma.current;
    if (view === undefined || instance === null) {
      return;
    }
    const ctx: ReduceContext = {
      view,
      forced,
      hover,
      hoveredEdge,
      labelsOnlyForced: hover !== null || (view.selectedNode ?? null) !== null,
    };
    // Labels that would overprint one already drawn are skipped (explorer
    // only; the desktop keeps Sigma's drawer).
    if (instance.getSetting("defaultDrawNodeLabel") !== drawLabel) {
      instance.setSetting("defaultDrawNodeLabel", drawLabel);
    }
    instance.setSetting("nodeReducer", (key, data) => reduceNode(key, data, ctx) as typeof data);
    instance.setSetting("edgeReducer", (key, data) => reduceEdge(key, data, ctx) as typeof data);
    instance.refresh();
  }, [built, view, forced, hover, hoveredEdge, drawLabel]);

  // Frame a newly installed scene on what is visible. Runs after the view's
  // reducers, so hidden tests or layers do not pull the frame off-centre.
  useEffect(() => {
    const instance = sigma.current;
    if (!pendingFit.current || instance === null) {
      return;
    }
    pendingFit.current = false;
    fitRenderer(instance as unknown as FramableRenderer, null, { duration: 0 });
  }, [built, view]);

  useEffect(() => {
    onSigma?.(sigma.current);
  }, [built, onSigma]);

  // Tear down only when the component actually goes away.
  useEffect(
    () => () => {
      sigma.current?.kill();
      sigma.current = null;
    },
    [],
  );

  const nodeKindLabel = view?.nodeKindLabel ?? ((kind: string) => kind);
  const edgeKindLabel = view?.edgeKindLabel ?? ((kind: string) => kind);
  const graph = built.graph;
  const nodeLabel = (key: string) => String(graph.getNodeAttribute(key, "label") ?? key);

  let readout: ReactElement | null = null;
  if (hovered !== null && graph.hasNode(hovered)) {
    const kind = graph.getNodeAttribute(hovered, "kind") as string | undefined;
    const outgoing = graph.outDegree(hovered);
    const incoming = graph.inDegree(hovered);
    readout = (
      <div className="graph-hover" role="status">
        <strong>{nodeLabel(hovered)}</strong>
        {kind !== undefined && <span className="graph-hover-kind">{nodeKindLabel(kind)}</span>}
        <span className="graph-hover-kind">
          {outgoing} out · {incoming} in
        </span>
      </div>
    );
  } else if (hoveredEdge !== null && graph.hasEdge(hoveredEdge)) {
    const kind = String(graph.getEdgeAttribute(hoveredEdge, "kind") ?? "");
    readout = (
      <div className="graph-hover graph-hover-edge" role="status">
        <strong>{nodeLabel(graph.source(hoveredEdge))}</strong>
        <span aria-label="to">→</span>
        <strong>{nodeLabel(graph.target(hoveredEdge))}</strong>
        <span className="graph-hover-kind">{edgeKindLabel(kind)}</span>
      </div>
    );
  }

  return (
    <div className="graph-surface">
      <div
        ref={container}
        className="graph-canvas"
        // The canvas itself is not semantically accessible — see the note in
        // App.tsx. This label is what a screen reader announces on reaching it,
        // and it points at the textual summary that is accessible.
        role="img"
        aria-label={`Architecture map: ${graph.order} nodes, ${graph.size} relationships. Drag to pan, scroll to zoom. A textual summary follows.`}
      />
      {readout}
    </div>
  );
}
