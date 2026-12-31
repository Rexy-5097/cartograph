/**
 * "Gaps in the map": every request Cartograph declined to connect, grouped by
 * the resolver's status, then by its reason, then by file, with every
 * candidate route and every reason the resolver recorded for it.
 *
 * A gap is not evidence of absence. The view says so, keeps the four kinds of
 * gap apart (ambiguous, unsupported, no match, and code that could not be
 * read, which has its own view), and never summarises a candidate list into
 * a single "best guess".
 *
 * Request files and candidate-route files open a source preview only when the
 * preview API serves them (see `sourceLinks.ts`); otherwise the path and line
 * stay visible as plain text with a "no preview" marker.
 */

import type { SceneNode } from "../session";
import type { AnalysisReport, RequestDecision, RouteCandidate } from "./api";
import { explainCompatibility, explainMatchReason, groupByReason, shownText } from "./gaps";
import { STATUS_MEANING, groupDecisions } from "./model";
import { defaultsWording } from "../evidence";
import { PLAIN_STATUS } from "./plain";
import ShowMore from "./ShowMore";
import SourceLocation, { NoPreview } from "./SourceLocation";
import { countUnavailable, unavailableNote } from "./sourceLinks";

interface Props {
  report: AnalysisReport;
  /** Requests not connected: every decision that is neither exact nor strong. */
  refusals: readonly RequestDecision[];
  /** Route nodes that ended a request without a resolved handler. */
  routeNodes: readonly SceneNode[];
  onSource: (file: string, line?: number) => void;
  /** Whether the preview API serves this file (see `sourceLinks.ts`). */
  canPreview: (file: string) => boolean;
  onRouteNode: (node: number) => void;
}

type Links = Pick<Props, "onSource" | "canPreview">;

/** A technical code, kept beside its explanation and readable on its own. */
function Code({ code }: { code: string }) {
  return (
    <code className="bx-code-tag" title="The resolver's own code for this">
      {code}
    </code>
  );
}

function Candidate({ c, onSource, canPreview }: { c: RouteCandidate } & Links) {
  const method = explainCompatibility("method", c.methodCompatibility);
  const path = explainCompatibility("path", c.pathCompatibility);
  return (
    <li className="bx-candidate">
      <div>
        <code>{c.route}</code>{" "}
        <SourceLocation file={c.file} line={c.line} canPreview={canPreview} onSource={onSource}>
          {c.file}:{c.line}
        </SourceLocation>
        {c.handler !== undefined && (
          <>
            {" "}→ <code>{c.handler}</code>
          </>
        )}{" "}
        <span className="bx-muted" title="An uncalibrated prior, not a probability">
          confidence {c.confidence.toFixed(2)}
        </span>
      </div>
      <dl className="bx-candidate-facts">
        <dt>Method</dt>
        <dd>
          {method.text} <Code code={method.code} />
        </dd>
        <dt>Path</dt>
        <dd>
          {path.text} <Code code={path.code} />
        </dd>
        {c.prefixDefaults !== undefined && (
          <>
            <dt>Rests on a default</dt>
            <dd>Served there only while {defaultsWording(c.prefixDefaults)}</dd>
          </>
        )}
        <dt>Reasons</dt>
        <dd>
          {c.reasons.length === 0 ? (
            <span className="bx-muted">none recorded</span>
          ) : (
            <ul className="bx-reasons">
              {c.reasons.map((r, i) => {
                const why = explainMatchReason(r);
                return (
                  <li key={`${r}:${i}`}>
                    {why.text} <Code code={why.code} />
                  </li>
                );
              })}
            </ul>
          )}
        </dd>
      </dl>
    </li>
  );
}

function Request({ d, onSource, canPreview }: { d: RequestDecision } & Links) {
  return (
    <li className="bx-request">
      <div className="bx-request-head">
        <code>{d.clientRoute}</code>
        {/* The file heading above carries the "no preview" marker. */}
        <SourceLocation file={d.clientFile} line={d.clientLine} canPreview={canPreview} onSource={onSource} marker={false}>
          line {d.clientLine}
        </SourceLocation>
      </div>
      {d.candidates.length > 0 && (
        <details className="bx-candidates-toggle">
          <summary>
            {d.candidates.length} candidate route{d.candidates.length === 1 ? "" : "s"}, with the
            reasons recorded
          </summary>
          <ol className="bx-candidates">
            {d.candidates.map((c, j) => (
              <Candidate key={j} c={c} onSource={onSource} canPreview={canPreview} />
            ))}
          </ol>
        </details>
      )}
    </li>
  );
}

export default function GapsView({ report, refusals, routeNodes, onSource, canPreview, onRouteNode }: Props) {
  const groups = groupDecisions(refusals);
  const previews = countUnavailable(
    refusals.flatMap((d) => [d.clientFile, ...d.candidates.map((c) => c.file)]),
    canPreview,
  );
  const note = unavailableNote(previews.total, previews.unavailable, previews.total === 1 ? "file named here" : "files named here");
  return (
    <section className="bx-list-view" aria-labelledby="bx-unresolved-title">
      <h1 id="bx-unresolved-title">Gaps in the map</h1>
      <p className="bx-lede">
        Places where the code makes a connection Cartograph could not prove — for example, a web
        request whose address is only known when the app runs. They are listed here instead of
        being drawn as guesses. <strong>A gap is not proof that nothing is connected.</strong>
      </p>
      {refusals.length > 0 && (
        <p className="bx-muted" role="status">
          {refusals.length.toLocaleString()} request{refusals.length === 1 ? "" : "s"} not connected:{" "}
          {groups.map((g) => `${g.items.length.toLocaleString()} ${PLAIN_STATUS[g.status].toLowerCase()}`).join(", ")}.
          Every one is listed below, grouped by why, then by file.
        </p>
      )}
      {note !== null && <p className="bx-muted bx-preview-note">{note}</p>}
      {groups.map((group) => (
        <details key={group.status} open className="bx-gap-status">
          <summary>
            {PLAIN_STATUS[group.status]}{" "}
            <span className="bx-count">{group.items.length}</span>{" "}
            <span className={`bx-status-pill bx-pill-${group.status}`}>{group.status}</span>
          </summary>
          <p className="bx-muted">{STATUS_MEANING[group.status]}</p>
          {groupByReason(group.items).map((reason) => (
            <details key={reason.key} className="bx-gap-reason" open={reason.count <= 200}>
              <summary>
                {reason.title} <span className="bx-count">{reason.count}</span>{" "}
                <span className="bx-muted">
                  in {reason.files.length} file{reason.files.length === 1 ? "" : "s"}
                </span>
              </summary>
              <p className="bx-gap-why">
                {reason.text} <Code code={reason.code} />
              </p>
              <ShowMore
                items={reason.files}
                step={20}
                noun="files"
                className="bx-gap-files"
                render={(f) => (
                  <li key={f.file} className="bx-gap-file">
                    <p className="bx-gap-file-name">
                      <SourceLocation file={f.file} canPreview={canPreview} onSource={onSource} marker={false}>
                        <code className="bx-path">{f.file}</code>
                      </SourceLocation>{" "}
                      <span className="bx-count">{f.items.length}</span>
                      {!canPreview(f.file) && (
                        <>
                          {" "}
                          <NoPreview />
                        </>
                      )}
                    </p>
                    <ShowMore
                      items={f.items}
                      step={25}
                      noun="requests"
                      className="bx-decisions"
                      render={(d, i) => (
                        <Request key={`${d.clientLine}:${i}`} d={d} onSource={onSource} canPreview={canPreview} />
                      )}
                    />
                  </li>
                )}
              />
            </details>
          ))}
        </details>
      ))}
      {routeNodes.length > 0 && (
        <details className="bx-gap-status">
          <summary>
            Endpoints reached without a known handler <span className="bx-count">{routeNodes.length}</span>{" "}
            <span className="bx-status-pill bx-pill-route">route node</span>
          </summary>
          <p className="bx-muted">
            A request that matched a route whose handler Cartograph could not resolve to one
            declaration ends at the route itself, rather than at a guessed function.
          </p>
          <ShowMore
            items={routeNodes}
            step={100}
            noun="endpoints"
            className="bx-decisions"
            render={(n) => (
              <li key={n.id}>
                <button type="button" className="bx-link" onClick={() => onRouteNode(n.id)}>
                  {n.label}
                </button>
              </li>
            )}
          />
        </details>
      )}
      {report.ormAmbiguous.length > 0 && (
        <details className="bx-gap-status">
          <summary>
            Model names not resolved to one declaration{" "}
            <span className="bx-count">{report.ormAmbiguous.length}</span>{" "}
            <span className="bx-status-pill bx-pill-ambiguous">ORM</span>
          </summary>
          <p className="bx-muted">
            Each of these model names is claimed by more than one class, so Cartograph drew no
            data-access line for it rather than pick one.{" "}
            {shownText(report.ormAmbiguous.length, report.ormAmbiguous.length, "names")}.
          </p>
          <ul className="bx-decisions">
            {report.ormAmbiguous.map((m) => (
              <li key={m}>
                <code>{m}</code>
              </li>
            ))}
          </ul>
        </details>
      )}
      {refusals.length === 0 && routeNodes.length === 0 && report.ormAmbiguous.length === 0 && (
        <p>Cartograph refused nothing in this analysis.</p>
      )}
      <p className="bx-muted bx-gap-footer">
        Code Cartograph could not read at all is listed under <em>Unreadable code</em>, not here:
        nothing inside it could be compared.
      </p>
    </section>
  );
}
