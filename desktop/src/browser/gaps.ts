/**
 * Gaps in the map, explained.
 *
 * The resolver records *why* it declined to connect a request to a route,
 * and the report carries those reasons as Rust `Debug` strings
 * (`ClientPrefixUnresolved`, `MethodUndeclared(ServerUnknown)`,
 * `StaticSegmentsAgree(2)`). This module turns each into a sentence a reader
 * can act on, and keeps the code beside it: the sentence is for reading, the
 * code is what to search for, quote in an issue, or check against
 * `crates/cartograph-resolver/src/matching.rs`.
 *
 * It explains; it does not reclassify. A request stays in the status the
 * resolver gave it, a candidate keeps every reason in the order recorded,
 * and a code this module does not know is shown as received rather than
 * guessed at.
 *
 * Wording follows the resolver's own definitions. In particular the number in
 * a per-position reason (`StaticSegmentsAgree(2)`) is the *position* in the
 * path, counted from 0, not a count; only `WildcardConsumedSuffix(n)` counts.
 */

import type { FileDiagnostic, RequestDecision } from "./api";

/** A sentence and the technical code it explains. */
export interface Explained {
  text: string;
  code: string;
  /** False when the code is not one this interface knows. */
  known: boolean;
}

/**
 * `UnsupportedReason`: why a request could not be compared at all, or could
 * not be joined to the route it fits.
 */
export const UNSUPPORTED_REASON: Record<string, { title: string; text: string }> = {
  ClientPathNotCanonical: {
    title: "Address built while the app runs",
    text: "The request's address is not a fixed pattern (it is assembled from an expression or matched by a pattern), so there is no path to compare with a route.",
  },
  ClientPrefixUnresolved: {
    title: "Unknown start of the address",
    text: "The address begins with a part Cartograph could not resolve, such as a base URL held in a variable, so lining it up with any route would be a guess.",
  },
  ClientTargetsAbsoluteHost: {
    title: "Address names a full host",
    text: "The address names a host (for example https://…), so it may call another service rather than this application. Cartograph does not assume it is local.",
  },
  RoutePrefixUnknown: {
    title: "Route not known to be served there",
    text: "Cartograph cannot confirm that the best route for this request is served at the address it matched. A router is included under a prefix the code does not fix, or a Django URL list is mounted by something Cartograph could not follow, under a pattern it cannot read, or only under other prefixes. Joining them would assume it is served there, so no link is drawn.",
  },
  SenderUnknown: {
    title: "May not be a request",
    text: "The address is in an object given to a function that nothing in the code shows to send requests: it may log the address, or link to it. The route it fits is kept as evidence, and no link is drawn.",
  },
  UnreadRouteMayServe: {
    title: "Another route may serve this",
    text: "A route whose address Cartograph could not read, such as one written as a regular expression, may take this request before the route it fits. The route it fits is kept as evidence, and no link is drawn.",
  },
  ServedByFrontEnd: {
    title: "Answered by the front end",
    text: "A file of the front end's own framework serves this address, so the request does not go to this route directly. That file may pass it on, which Cartograph does not follow. The route is kept as evidence, and no link is drawn.",
  },
};

/** `MethodCompatibility`: how a request's method relates to a route's. */
export const METHOD_COMPATIBILITY: Record<string, string> = {
  Exact: "methods agree",
  Incompatible: "methods differ",
  ClientUnknown: "the request does not state its method",
  ServerUnknown: "the route does not declare its method",
  BothUnknown: "neither side states a method",
};

/** `PathCompatibility`: how a request's path relates to a route's. */
export const PATH_COMPATIBILITY: Record<string, string> = {
  ExactStatic: "paths identical, every part fixed",
  ParameterBound: "route variables take fixed values from the request",
  VariableAligned: "part of the request's path is only known when the app runs",
  WildcardSuffix: "a wildcard at the end of the route absorbs the rest of the path",
  Incompatible: "the paths cannot describe the same request",
};

/** Splits `Name(argument)` into its name and argument. */
export function parseCode(code: string): { name: string; arg: string | null } {
  const open = code.indexOf("(");
  if (open < 0 || !code.endsWith(")")) {
    return { name: code, arg: null };
  }
  return { name: code.slice(0, open), arg: code.slice(open + 1, -1) };
}

/** A 0-based path position, as a reader counts it. */
function part(arg: string | null): string {
  const n = Number(arg);
  return Number.isInteger(n) && n >= 0 ? `path part ${n + 1}` : `path part ${arg ?? "?"}`;
}

/** One `MatchReason`, explained. */
export function explainMatchReason(code: string): Explained {
  const { name, arg } = parseCode(code);
  const known = (text: string): Explained => ({ text, code, known: true });
  switch (name) {
    case "MethodExact":
      return known("the methods agree");
    case "MethodUndeclared": {
      const method = arg === null ? undefined : METHOD_COMPATIBILITY[arg];
      return known(
        `no method to compare${method === undefined ? "" : ` (${method})`}, so the match rests on the path alone`,
      );
    }
    case "StaticPathExact":
      return known("the paths are identical");
    case "StaticSegmentsAgree":
      return known(`${part(arg)} is fixed on both sides and agrees`);
    case "ParameterBoundToLiteral":
      return known(`${part(arg)}: a route variable takes a fixed value from the request`);
    case "ClientValueUnknown":
      return known(`${part(arg)}: the request's value is only known when the app runs`);
    case "UnknownValueAgainstLiteral":
      return known(
        `${part(arg)}: a value only known when the app runs would have to equal the route's fixed text; possible, not verified`,
      );
    case "WildcardConsumedSuffix": {
      const n = Number(arg);
      return known(
        `a wildcard at the end of the route absorbs ${Number.isInteger(n) ? n : arg} trailing part${n === 1 ? "" : "s"}`,
      );
    }
    case "TrailingSlashDiffers":
      return known("the paths differ by a trailing slash");
    case "DeclaredFirst":
      return known("this route is declared before the others that fit, and the framework takes the first");
    case "PrefixIsADefault":
      return known("the start of the route's path is the default of a setting, which a deployment may change");
    case "NoDiscriminatingStaticSegment":
      return known(
        "no fixed path part is shared, so nothing distinguishes this route from any other of the same shape",
      );
    default:
      return { text: "not described by this interface yet", code, known: false };
  }
}

/** A method or path compatibility, explained. */
export function explainCompatibility(kind: "method" | "path", code: string): Explained {
  const table = kind === "method" ? METHOD_COMPATIBILITY : PATH_COMPATIBILITY;
  const text = table[code];
  return text === undefined
    ? { text: "not described by this interface yet", code, known: false }
    : { text, code, known: true };
}

/** An `UnsupportedReason`, explained. */
export function explainUnsupported(code: string | undefined): Explained & { title: string } {
  if (code === undefined) {
    return {
      title: "No reason recorded",
      text: "The resolver did not record why this request could not be compared.",
      code: "(none)",
      known: false,
    };
  }
  const entry = UNSUPPORTED_REASON[code];
  return entry === undefined
    ? { title: code, text: "Not described by this interface yet.", code, known: false }
    : { ...entry, code, known: true };
}

// ── Grouping ───────────────────────────────────────────────────────────

/** Requests that share a reason, split by the file they are in. */
export interface ReasonGroup {
  /** Stable key: the reason code, or a derived key for statuses without one. */
  key: string;
  title: string;
  text: string;
  /** The technical code shown beside the sentence. */
  code: string;
  count: number;
  files: { file: string; items: RequestDecision[] }[];
}

/**
 * Why a refusal of this status happened, as a grouping key. `unsupported`
 * carries its own reason; `ambiguous` is split by how many candidates
 * remained, because "two routes fit" and "one route fits only by assuming an
 * unknown value" call for different fixes.
 */
export function reasonOf(decision: RequestDecision): {
  key: string;
  title: string;
  text: string;
  code: string;
} {
  switch (decision.status) {
    case "unsupported": {
      const why = explainUnsupported(decision.unsupportedReason);
      return { key: why.code, title: why.title, text: why.text, code: why.code };
    }
    case "ambiguous":
      // The best candidate comes first. One whose path is proved is not passed
      // over for one that rests on a default.
      if (
        decision.candidates[0]?.prefixDefaults !== undefined &&
        decision.candidates.some((c) => c.prefixDefaults === undefined)
      ) {
        return {
          key: "ambiguous:default",
          title: "The best route rests on a setting's default",
          text: "More than one route fits, and the best one is served at this address only while a setting keeps its default. Cartograph does not pick between them.",
          code: `Ambiguous, ${decision.candidates.length} candidates`,
        };
      }
      if (decision.candidates.length >= 2) {
        return {
          key: "ambiguous:several",
          title: "Several routes fit equally well",
          text: "More than one route remains plausible, and Cartograph does not pick between them.",
          code: "Ambiguous, 2+ candidates",
        };
      }
      if (decision.candidates.length === 0) {
        return {
          key: "ambiguous:none",
          title: "Undecided, with no candidate recorded",
          text: "The resolver left this request undecided and recorded no candidate route for it.",
          code: "Ambiguous, 0 candidates",
        };
      }
      return {
        key: "ambiguous:unverified",
        title: "One route fits, but only by assumption",
        text: "The only fitting route would match by accepting a value known only when the app runs, or a route that accepts any path of its shape. Cartograph does not accept a match it cannot verify.",
        code: `Ambiguous, ${decision.candidates.length} candidate${decision.candidates.length === 1 ? "" : "s"}`,
      };
    case "no-match":
      return {
        key: "no-match",
        title: "No route in the analysed code fits",
        text: "No route has this path, or none whose method fits. The route may be outside the repository, generated at run time, or declared in a way Cartograph does not read.",
        code: "NoMatch",
      };
    default:
      return {
        key: decision.status,
        title: "Other",
        text: "A decision kind this interface does not know. Shown as reported.",
        code: decision.status,
      };
  }
}

/** Groups one status's refusals by reason, then by file; largest first. */
export function groupByReason(decisions: readonly RequestDecision[]): ReasonGroup[] {
  const groups = new Map<string, ReasonGroup>();
  for (const decision of decisions) {
    const why = reasonOf(decision);
    let group = groups.get(why.key);
    if (group === undefined) {
      group = { ...why, count: 0, files: [] };
      groups.set(why.key, group);
    }
    group.count += 1;
    let file = group.files.find((f) => f.file === decision.clientFile);
    if (file === undefined) {
      file = { file: decision.clientFile, items: [] };
      group.files.push(file);
    }
    file.items.push(decision);
  }
  const out = [...groups.values()];
  for (const group of out) {
    group.files.sort((a, b) => b.items.length - a.items.length || a.file.localeCompare(b.file));
    for (const file of group.files) {
      file.items.sort((a, b) => a.clientLine - b.clientLine);
    }
  }
  return out.sort((a, b) => b.count - a.count || a.key.localeCompare(b.key));
}

/** Parser diagnostics grouped by file, most first. */
export function groupDiagnostics(
  diagnostics: readonly FileDiagnostic[],
): { file: string; items: FileDiagnostic[] }[] {
  const byFile = new Map<string, FileDiagnostic[]>();
  for (const d of diagnostics) {
    const list = byFile.get(d.file) ?? [];
    list.push(d);
    byFile.set(d.file, list);
  }
  return [...byFile.entries()]
    .map(([file, items]) => ({
      file,
      items: [...items].sort((a, b) => (a.line ?? 0) - (b.line ?? 0)),
    }))
    .sort((a, b) => b.items.length - a.items.length || a.file.localeCompare(b.file));
}

/** How many of a list are shown, and the sentence that says so. */
export function shownText(shown: number, total: number, noun: string): string {
  return shown >= total
    ? `All ${total.toLocaleString()} ${noun} shown`
    : `Showing ${shown.toLocaleString()} of ${total.toLocaleString()} ${noun}`;
}
