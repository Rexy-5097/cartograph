/**
 * "Unreadable code": every parser diagnostic, grouped by file, each with a
 * link to its source line where the preview API serves that file. Anything
 * inside a skipped region is missing from the map, so this list is the other
 * half of "a gap is not proof of absence".
 *
 * A file whose only content was unreadable often holds no part of the map, so
 * the preview refuses it; such a file keeps its path and line numbers as plain
 * text with a "no preview" marker (see `sourceLinks.ts`).
 */

import type { AnalysisReport } from "./api";
import { groupDiagnostics } from "./gaps";
import { tally } from "./model";
import ShowMore from "./ShowMore";
import SourceLocation, { NoPreview } from "./SourceLocation";
import { countUnavailable, unavailableNote } from "./sourceLinks";

interface Props {
  report: AnalysisReport;
  onSource: (file: string, line?: number) => void;
  /** Whether the preview API serves this file (see `sourceLinks.ts`). */
  canPreview: (file: string) => boolean;
}

export default function DiagnosticsView({ report, onSource, canPreview }: Props) {
  const files = groupDiagnostics(report.diagnostics);
  const bySeverity = tally(report.diagnostics.map((d) => d.severity));
  const byKind = tally(report.diagnostics.map((d) => d.kind));
  const previews = countUnavailable(files.map((f) => f.file), canPreview);
  const note = unavailableNote(previews.total, previews.unavailable, previews.total === 1 ? "file" : "files");
  return (
    <section className="bx-list-view" aria-labelledby="bx-diag-title">
      <h1 id="bx-diag-title">Unreadable code</h1>
      <p className="bx-lede">
        Parts of files Cartograph could not read, so anything inside them is missing from the map.{" "}
        {report.totals.files_failed} file{report.totals.files_failed === 1 ? "" : "s"} could not be
        read at all; {report.totals.files_with_diagnostics} had a region it skipped.
      </p>
      {report.diagnostics.length === 0 ? (
        <p>No parser diagnostics.</p>
      ) : (
        <>
          <p className="bx-muted" role="status">
            {report.diagnostics.length.toLocaleString()} diagnostic
            {report.diagnostics.length === 1 ? "" : "s"} in {files.length.toLocaleString()} file
            {files.length === 1 ? "" : "s"}. By severity:{" "}
            {bySeverity.map(([s, n]) => `${n.toLocaleString()} ${s}`).join(", ")}. By kind:{" "}
            {byKind.map(([k, n]) => `${n.toLocaleString()} ${k}`).join(", ")}.
          </p>
          {note !== null && <p className="bx-muted bx-preview-note">{note}</p>}
          <ShowMore
            items={files}
            step={30}
            noun="files"
            className="bx-diag-files"
            render={(f) => (
              <li key={f.file}>
                <details open={f.items.length <= 10}>
                  <summary>
                    <code className="bx-path">{f.file}</code> <span className="bx-count">{f.items.length}</span>
                    {!canPreview(f.file) && (
                      <>
                        {" "}
                        <NoPreview />
                      </>
                    )}
                  </summary>
                  <table className="bx-table">
                    <thead>
                      <tr>
                        <th>Line</th>
                        <th>Severity</th>
                        <th>Kind</th>
                        <th>Message</th>
                      </tr>
                    </thead>
                    <ShowMore
                      as="tbody"
                      items={f.items}
                      step={50}
                      noun="diagnostics"
                      render={(d, i) => (
                        <tr key={i}>
                          <td>
                            <SourceLocation
                              file={d.file}
                              line={d.line ?? undefined}
                              canPreview={canPreview}
                              onSource={onSource}
                              marker={false}
                            >
                              {d.line ?? "file"}
                            </SourceLocation>
                          </td>
                          <td>{d.severity}</td>
                          <td>{d.kind}</td>
                          <td>{d.message}</td>
                        </tr>
                      )}
                    />
                  </table>
                </details>
              </li>
            )}
          />
        </>
      )}
    </section>
  );
}
