/**
 * Which source locations can open a preview (Task 12.1).
 *
 * The preview API (`cartograph-desktop::source::excerpt`, behind
 * `GET /api/source`) serves a file only when the analysed graph cites it: a
 * node or an edge must be located in exactly that repository-relative path.
 * Any other path is refused with "That file is not part of this analysis."
 * before the file system is touched. That rule is a security boundary in
 * Rust and is not changed here.
 *
 * The diagnostics and gaps lists name files the graph may not cite: a test
 * file whose only content is an unreadable region, a request in a file where
 * Cartograph extracted no part, a candidate route whose file holds no node.
 * The window must not offer those as links.
 *
 * The report lists every node with its file (`AnalysisReport.nodes`). It
 * does not list edge locations, so a file cited only by an edge would be
 * classed as unavailable here although the server would serve it. On the
 * README example, AutoGPT and Plane this never happens: every probed file
 * that the server served is a node's file, and every node's file is served
 * (Task 12 report, section 10). The error is in the safe direction: a
 * location is never offered as a link that the server will refuse.
 */

import type { AnalysisReport } from "./api";

/** Whether a source location can open a preview. */
export type PreviewAvailability = "available" | "not-in-analysis";

/** The files the preview API serves for this analysis, as far as the report shows. */
export function previewableFiles(report: Pick<AnalysisReport, "nodes">): ReadonlySet<string> {
  const files = new Set<string>();
  for (const node of report.nodes) {
    if (node.file !== undefined && node.file !== "") {
      files.add(node.file);
    }
  }
  return files;
}

/** A predicate over file paths, for views that should not hold the set. */
export function previewPredicate(files: ReadonlySet<string>): (file: string) => boolean {
  return (file) => files.has(file);
}

export function availabilityOf(file: string, canPreview: (file: string) => boolean): PreviewAvailability {
  return canPreview(file) ? "available" : "not-in-analysis";
}

/** The tooltip on a "no preview" tag, and the sentence a view shows once. */
export const NO_PREVIEW_REASON =
  "The source preview opens only files that contain at least one part of this analysis's map. This file contains none, so its path and line are listed without a preview.";

/** How many of `files` (distinct) cannot be previewed. */
export function countUnavailable(
  files: Iterable<string>,
  canPreview: (file: string) => boolean,
): { total: number; unavailable: number } {
  const distinct = new Set(files);
  let unavailable = 0;
  for (const file of distinct) {
    if (!canPreview(file)) {
      unavailable += 1;
    }
  }
  return { total: distinct.size, unavailable };
}

/**
 * The view-level explanation, or null when every file can be previewed.
 * Counts are of distinct files, so a reader can check them against the list.
 */
export function unavailableNote(total: number, unavailable: number, what: string): string | null {
  if (unavailable === 0) {
    return null;
  }
  const all = unavailable === total;
  const count = all
    ? `${unavailable === 1 ? "The" : `All ${unavailable.toLocaleString()}`} ${what}`
    : `${unavailable.toLocaleString()} of ${total.toLocaleString()} ${what}`;
  return `${count} ${unavailable === 1 ? "has" : "have"} no source preview, marked “no preview”. The preview opens only files that contain at least one part of this analysis's map, and ${unavailable === 1 ? "this one contains" : "these contain"} none. Their paths and line numbers are still listed.`;
}

/** The message for a preview that was offered but failed: never the unavailable state. */
export function previewFailedText(file: string, line: number | undefined, reason: string): string {
  return `The source preview of ${file}${line !== undefined ? `:${line}` : ""} could not be opened: ${reason}`;
}
