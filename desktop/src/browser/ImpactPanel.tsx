/**
 * "Impact of a change": every part that depends on the selected one, grouped
 * so a reader can see where a change lands (see `impact.ts`).
 *
 * Nothing is cut. Every group states how many rows it holds, closed groups
 * keep their count in their heading, and the totals at the top are counts of
 * the same rows. Each row selects its part in the inspector, opens its source
 * line, and shows the relationship it was reached through (its proof).
 */

import { useMemo, useState } from "react";

import type { BlastResult } from "../session";
import {
  type ImpactArea,
  type ImpactNodeInfo,
  type ImpactRow,
  type ImpactSection,
  distanceText,
  groupImpact,
} from "./impact";
import { PLAIN_LAYER, plainKind } from "./plain";

/** An area opens by itself when it is this small. */
const AREA_OPEN_UP_TO = 30;

interface Props {
  blast: BlastResult;
  label: (node: number) => string;
  info: (node: number) => ImpactNodeInfo | undefined;
  /** Select a part: the inspector shows it and the map centres on it. */
  onNode: (node: number) => void;
  /** Show the relationship a part was reached through. */
  onEdge: (edge: number) => void;
  /** Open a source line. */
  onSource: (file: string, line?: number) => void;
}

function shortKind(kind: string): string {
  return kind === "" ? "" : plainKind(kind).replace(/^An? /, "").toLowerCase();
}

function baseName(file: string): string {
  const at = file.lastIndexOf("/");
  return at < 0 ? file : file.slice(at + 1);
}

export default function ImpactPanel({ blast, label, info, onNode, onEdge, onSource }: Props) {
  const summary = useMemo(() => groupImpact(blast, info), [blast, info]);
  // Bumped to remount the groups all open or all closed; `null` restores
  // each group's own default.
  const [expand, setExpand] = useState<{ open: boolean; version: number } | null>(null);
  const target = info(blast.target);

  const row = (r: ImpactRow) => (
    <li key={r.node} className="bx-impact-row">
      <button type="button" className="bx-link bx-impact-name" onClick={() => onNode(r.node)}
        title="Select it: details in the side panel, centred on the map">
        <code>{r.label}</code>
      </button>
      <span className="bx-kind">{shortKind(r.kind) || "part"}</span>
      {r.file !== undefined ? (
        <button type="button" className="bx-link bx-impact-loc" onClick={() => onSource(r.file ?? "", r.line)}
          aria-label={`Open ${r.file}${r.line !== undefined ? ` at line ${r.line}` : ""}`}
          title={`${r.file}${r.line !== undefined ? `:${r.line}` : ""}`}>
          {baseName(r.file)}{r.line !== undefined ? `:${r.line}` : ""}
        </button>
      ) : (
        <span className="bx-muted bx-impact-loc">no source line</span>
      )}
      <span className="bx-impact-dist">{distanceText(r.depth)}</span>
      <span className="bx-impact-conf" title="Confidence along the path: an uncalibrated prior, not a probability">
        {r.confidence.toFixed(2)}
        {r.restsOnDefault && (
          <span title="Holds only while a setting keeps the default the code states; the proof names it">
            {" "}(default)
          </span>
        )}
      </span>
      <button type="button" className="bx-hop" onClick={() => onEdge(r.via)}
        title="Show the relationship it was reached through, with its evidence">
        proof
      </button>
    </li>
  );

  const area = (a: ImpactArea, sectionOpen: boolean) => (
    <details key={a.area ?? "(none)"} className="bx-impact-area"
      open={expand !== null ? expand.open : sectionOpen && a.count <= AREA_OPEN_UP_TO}>
      <summary>
        <code className="bx-path">{a.area ?? "No source file"}</code>{" "}
        <span className="bx-count">{a.count}</span>{" "}
        <span className="bx-muted">nearest {distanceText(a.nearest)}</span>
      </summary>
      {a.files.map((f) => (
        <div key={f.file ?? "(none)"} className="bx-impact-file">
          <p className="bx-impact-file-name">
            {f.file === null ? <span className="bx-muted">Database tables (no source file)</span> : <code className="bx-path">{f.file}</code>}{" "}
            <span className="bx-count">{f.rows.length}</span>
          </p>
          <ol className="bx-impact-rows">{f.rows.map(row)}</ol>
        </div>
      ))}
    </details>
  );

  const section = (s: ImpactSection) => {
    const open = expand !== null ? expand.open : !s.test;
    return (
      <details key={s.test ? "test" : "app"} className="bx-impact-section" open={open}>
        <summary>
          {s.test ? "Automated tests" : "Application code"} <span className="bx-count">{s.count}</span>
          {s.root !== "" && <span className="bx-muted"> under <code className="bx-path">{s.root}</code></span>}
        </summary>
        {s.layers.map((l) => (
          <details key={l.layer} className="bx-impact-layer" open={expand !== null ? expand.open : !s.test}>
            <summary>
              {PLAIN_LAYER[l.layer]} <span className="bx-count">{l.count}</span>{" "}
              <span className="bx-muted">
                in {l.areas.length} area{l.areas.length === 1 ? "" : "s"}, nearest {distanceText(l.nearest)}
              </span>
            </summary>
            {l.areas.map((a) => area(a, !s.test))}
          </details>
        ))}
      </details>
    );
  };

  return (
    <div className="bx-trace bx-impact">
      <p className="bx-eyebrow-dark">Impact of a change</p>
      <h2>If you change {label(blast.target)}</h2>
      {target?.file !== undefined && (
        <p className="bx-muted">
          {shortKind(target.kind) || "part"} at{" "}
          <button type="button" className="bx-link" onClick={() => onSource(target.file ?? "", target.line)}>
            <code className="bx-path">{target.file}{target.line !== undefined ? `:${target.line}` : ""}</code>
          </button>
        </p>
      )}
      {summary.total === 0 ? (
        <p>No other code is proven to depend on it.</p>
      ) : (
        <>
          <p className="bx-impact-totals" role="status">
            <strong>
              {summary.total.toLocaleString()} {summary.total === 1 ? "part depends" : "parts depend"} on it
            </strong>
            : {summary.application.toLocaleString()} in application code,{" "}
            {summary.test.toLocaleString()} in automated tests. {summary.direct.toLocaleString()}{" "}
            {summary.direct === 1 ? "depends" : "depend"} on it directly
            {summary.maxDepth > 1 ? `; the furthest is ${summary.maxDepth} steps away` : ""}.
          </p>
          <p className="bx-muted bx-impact-note">
            Every part is listed below; closed groups show their count.{" "}
            {blast.reached.some((r) => r.restsOnDefault === true)
              ? "Counted are proven connections, and those marked “default”, which hold only while a setting keeps its default. Anything"
              : "Only proven connections count, so anything"}{" "}
            under “Gaps in the map” could add more. Confidence is an
            uncalibrated prior, not a probability.
          </p>
          <div className="bx-impact-tools">
            <button type="button" className="bx-button bx-small"
              onClick={() => setExpand((e) => ({ open: true, version: (e?.version ?? 0) + 1 }))}>
              Expand all
            </button>
            <button type="button" className="bx-button bx-small"
              onClick={() => setExpand((e) => ({ open: false, version: (e?.version ?? 0) + 1 }))}>
              Collapse all
            </button>
          </div>
          <div className="bx-impact-head" aria-hidden="true">
            <span>Part</span><span>Kind</span><span>File and line</span><span>Distance</span><span>Confidence</span><span />
          </div>
          <div key={expand?.version ?? 0}>{summary.sections.map(section)}</div>
        </>
      )}
    </div>
  );
}
