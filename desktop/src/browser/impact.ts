/**
 * Impact of a change, grouped for reading.
 *
 * The Rust `blast` query answers "what depends on this?" with one flat list:
 * every reached node, its distance in steps, the confidence along the way and
 * the relationship it was reached through. This module only *arranges* that
 * list. It adds no node, drops no node and computes no new figure: every
 * total it reports is a count of the rows it was given, and
 * `impact.test.ts` checks that the rows going in are exactly the rows coming
 * out.
 *
 * The arrangement, outermost first:
 *
 * 1. application code, then automated tests (by the explorer's file-name
 *    rule, `isTestPath`), so the code a change ships with comes first;
 * 2. the part of the system (`Layer`);
 * 3. the area: the first folder below the deepest folder every affected file
 *    shares, so a monorepo splits into its packages and a small project into
 *    its folders;
 * 4. the file;
 * 5. within a file, nearest first, then by name.
 */

import type { BlastResult } from "../session";
import { type Layer, isTestPath } from "./model";

/** What the grouping needs to know about one reached node. */
export interface ImpactNodeInfo {
  label: string;
  kind: string;
  file?: string | undefined;
  line?: number | undefined;
  layer: Layer;
}

/** One affected part, with everything the row shows. */
export interface ImpactRow {
  node: number;
  label: string;
  kind: string;
  file?: string | undefined;
  line?: number | undefined;
  layer: Layer;
  /** Steps from the changed part: 1 means it depends on it directly. */
  depth: number;
  /** An uncalibrated prior along the path, not a probability. */
  confidence: number;
  /** The relationship it was reached through: its proof. */
  via: number;
  /** Whether the path to it holds only while a setting keeps its default. */
  restsOnDefault: boolean;
  test: boolean;
}

export interface ImpactFile {
  /** The file, or `null` for parts with no source file (tables). */
  file: string | null;
  rows: ImpactRow[];
}

export interface ImpactArea {
  /** The folder, or `null` for parts with no source file. */
  area: string | null;
  count: number;
  nearest: number;
  files: ImpactFile[];
}

export interface ImpactLayer {
  layer: Layer;
  count: number;
  nearest: number;
  areas: ImpactArea[];
}

export interface ImpactSection {
  test: boolean;
  count: number;
  /** The folder every file in the section shares, or `""` for none. */
  root: string;
  layers: ImpactLayer[];
}

export interface ImpactSummary {
  target: number;
  total: number;
  application: number;
  test: number;
  /** Parts one step away. */
  direct: number;
  /** The furthest distance reached, in steps; 0 when nothing is reached. */
  maxDepth: number;
  /** Application first, then tests; a section with no rows is omitted. */
  sections: ImpactSection[];
}

/** The order parts of the system are listed in: the request's path through a stack. */
export const LAYER_ORDER: Layer[] = ["frontend", "api", "backend", "model", "database", "external", "other"];

/** The folder of a path, or `""` for a file at the top level. */
function folderOf(file: string): string {
  const at = file.lastIndexOf("/");
  return at < 0 ? "" : file.slice(0, at);
}

/** The deepest folder every path shares (`""` when they share none). */
export function commonFolder(files: readonly string[]): string {
  if (files.length === 0) {
    return "";
  }
  let common = folderOf(files[0] ?? "").split("/").filter((s) => s !== "");
  for (const file of files.slice(1)) {
    const parts = folderOf(file).split("/").filter((s) => s !== "");
    let i = 0;
    while (i < common.length && i < parts.length && common[i] === parts[i]) {
      i += 1;
    }
    common = common.slice(0, i);
    if (common.length === 0) {
      break;
    }
  }
  return common.join("/");
}

/**
 * The area a file belongs to under `root`: `root` plus the next folder down,
 * or `root` itself for a file directly in it.
 */
export function areaOf(file: string, root: string): string {
  const folder = folderOf(file);
  const rest = root === "" ? folder : folder.startsWith(`${root}/`) ? folder.slice(root.length + 1) : "";
  const next = rest.split("/").find((s) => s !== "");
  if (next === undefined) {
    return root === "" ? "(top level)" : root;
  }
  return root === "" ? next : `${root}/${next}`;
}

function byNearestThenName(a: ImpactRow, b: ImpactRow): number {
  return a.depth - b.depth || a.label.localeCompare(b.label) || a.node - b.node;
}

function groupSection(rows: ImpactRow[], test: boolean): ImpactSection {
  const root = commonFolder(rows.flatMap((r) => (r.file === undefined ? [] : [r.file])));
  const layers: ImpactLayer[] = [];
  for (const layer of LAYER_ORDER) {
    const inLayer = rows.filter((r) => r.layer === layer);
    if (inLayer.length === 0) {
      continue;
    }
    const byArea = new Map<string | null, ImpactRow[]>();
    for (const row of inLayer) {
      const area = row.file === undefined ? null : areaOf(row.file, root);
      const list = byArea.get(area) ?? [];
      list.push(row);
      byArea.set(area, list);
    }
    const areas: ImpactArea[] = [...byArea.entries()].map(([area, areaRows]) => {
      const byFile = new Map<string | null, ImpactRow[]>();
      for (const row of areaRows) {
        const key = row.file ?? null;
        const list = byFile.get(key) ?? [];
        list.push(row);
        byFile.set(key, list);
      }
      const files: ImpactFile[] = [...byFile.entries()]
        .map(([file, fileRows]) => ({ file, rows: [...fileRows].sort(byNearestThenName) }))
        .sort(
          (a, b) =>
            (a.rows[0]?.depth ?? 0) - (b.rows[0]?.depth ?? 0) ||
            (a.file ?? "").localeCompare(b.file ?? ""),
        );
      return {
        area,
        count: areaRows.length,
        nearest: Math.min(...areaRows.map((r) => r.depth)),
        files,
      };
    });
    areas.sort(
      (a, b) => a.nearest - b.nearest || b.count - a.count || (a.area ?? "").localeCompare(b.area ?? ""),
    );
    layers.push({
      layer,
      count: inLayer.length,
      nearest: Math.min(...inLayer.map((r) => r.depth)),
      areas,
    });
  }
  return { test, count: rows.length, root, layers };
}

/**
 * Arranges a blast result for reading. `info` describes a node; a node it
 * cannot describe is still listed, by id, in the "other" part.
 */
export function groupImpact(
  blast: BlastResult,
  info: (node: number) => ImpactNodeInfo | undefined,
): ImpactSummary {
  const rows: ImpactRow[] = blast.reached.map((entry) => {
    const known = info(entry.node);
    return {
      node: entry.node,
      label: known?.label ?? `node ${entry.node}`,
      kind: known?.kind ?? "",
      file: known?.file,
      line: known?.line,
      layer: known?.layer ?? "other",
      depth: entry.depth,
      confidence: entry.confidence,
      via: entry.via,
      restsOnDefault: entry.restsOnDefault === true,
      test: isTestPath(known?.file),
    };
  });
  const application = rows.filter((r) => !r.test);
  const tests = rows.filter((r) => r.test);
  const sections: ImpactSection[] = [];
  if (application.length > 0) {
    sections.push(groupSection(application, false));
  }
  if (tests.length > 0) {
    sections.push(groupSection(tests, true));
  }
  return {
    target: blast.target,
    total: rows.length,
    application: application.length,
    test: tests.length,
    direct: rows.filter((r) => r.depth === 1).length,
    maxDepth: rows.reduce((m, r) => Math.max(m, r.depth), 0),
    sections,
  };
}

/** Every row of a summary, in reading order. For tests and for "copy". */
export function impactRows(summary: ImpactSummary): ImpactRow[] {
  return summary.sections.flatMap((s) =>
    s.layers.flatMap((l) => l.areas.flatMap((a) => a.files.flatMap((f) => f.rows))),
  );
}

/** "1 step" / "direct" wording for a distance. */
export function distanceText(depth: number): string {
  return depth <= 1 ? "direct" : `${depth} steps`;
}
