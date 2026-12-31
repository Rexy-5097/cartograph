/**
 * Gaps and diagnostics (Task 12, workstream C).
 *
 * The first block reads the resolver's own enums from
 * `crates/cartograph-resolver/src/matching.rs`, so a reason added in Rust
 * without a plain-language explanation here fails this test rather than
 * reaching a reader as a bare code.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import type { FileDiagnostic, RequestDecision } from "./api";
import {
  METHOD_COMPATIBILITY,
  PATH_COMPATIBILITY,
  UNSUPPORTED_REASON,
  explainCompatibility,
  explainMatchReason,
  explainUnsupported,
  groupByReason,
  groupDiagnostics,
  parseCode,
  reasonOf,
  shownText,
} from "./gaps";

const MATCHING_RS = fileURLToPath(
  new URL("../../../crates/cartograph-resolver/src/matching.rs", import.meta.url),
);

/** The variant names of a Rust `pub enum`, read from source. */
function variants(source: string, name: string): string[] {
  const start = source.indexOf(`pub enum ${name} {`);
  expect(start, `enum ${name} not found in matching.rs`).toBeGreaterThanOrEqual(0);
  const body = source.slice(start, source.indexOf("\n}", start));
  return [...body.matchAll(/^ {4}([A-Z][A-Za-z]*)\b/gm)].map((m) => m[1] ?? "");
}

describe("every reason the resolver can give has an explanation", () => {
  const source = readFileSync(MATCHING_RS, "utf8");

  it("UnsupportedReason", () => {
    const names = variants(source, "UnsupportedReason");
    expect(names.length).toBeGreaterThan(0);
    for (const v of names) {
      expect(UNSUPPORTED_REASON[v], v).toBeDefined();
      expect(explainUnsupported(v).known).toBe(true);
    }
  });

  it("names a route not known to be served where it matched", () => {
    const explained = explainUnsupported("RoutePrefixUnknown");
    expect(explained.known).toBe(true);
    expect(explained.title).toBe("Route not known to be served there");
  });

  it("says that another route may take the request first", () => {
    expect(explainUnsupported("UnreadRouteMayServe").title).toBe("Another route may serve this");
  });

  it("MethodCompatibility and PathCompatibility", () => {
    for (const v of variants(source, "MethodCompatibility")) {
      expect(METHOD_COMPATIBILITY[v], v).toBeDefined();
    }
    for (const v of variants(source, "PathCompatibility")) {
      expect(PATH_COMPATIBILITY[v], v).toBeDefined();
    }
  });

  it("MatchReason", () => {
    const names = variants(source, "MatchReason");
    expect(names).toContain("StaticSegmentsAgree");
    for (const v of names) {
      // The report serialises with `{:?}`, so a tuple variant arrives as `Name(arg)`.
      expect(explainMatchReason(`${v}(0)`).known, v).toBe(true);
      expect(explainMatchReason(v).known, v).toBe(true);
    }
  });
});

describe("explanations", () => {
  it("splits a Debug string into its name and argument", () => {
    expect(parseCode("MethodUndeclared(ServerUnknown)")).toEqual({ name: "MethodUndeclared", arg: "ServerUnknown" });
    expect(parseCode("TrailingSlashDiffers")).toEqual({ name: "TrailingSlashDiffers", arg: null });
  });

  it("counts path positions from 1 for a reader (the resolver counts from 0)", () => {
    expect(explainMatchReason("StaticSegmentsAgree(0)").text).toContain("path part 1");
    expect(explainMatchReason("UnknownValueAgainstLiteral(2)").text).toContain("path part 3");
    expect(explainMatchReason("UnknownValueAgainstLiteral(2)").text).toContain("not verified");
  });

  it("treats the wildcard's number as a count", () => {
    expect(explainMatchReason("WildcardConsumedSuffix(2)").text).toContain("2 trailing parts");
  });

  it("nests the method explanation inside MethodUndeclared", () => {
    const why = explainMatchReason("MethodUndeclared(ServerUnknown)");
    expect(why.text).toContain("the route does not declare its method");
    expect(why.text).toContain("path alone");
    expect(why.code).toBe("MethodUndeclared(ServerUnknown)");
  });

  it("keeps an unknown code as received, marked unknown", () => {
    expect(explainMatchReason("SomethingNew(4)")).toEqual({
      text: "not described by this interface yet",
      code: "SomethingNew(4)",
      known: false,
    });
    expect(explainCompatibility("path", "Novel").known).toBe(false);
    expect(explainUnsupported(undefined).known).toBe(false);
  });
});

const decision = (over: Partial<RequestDecision>): RequestDecision => ({
  clientFile: "web/api.ts",
  clientLine: 1,
  clientRoute: "GET /api/x",
  status: "unsupported",
  candidates: [],
  ...over,
});

const candidate = {
  route: "GET /api/{id}",
  file: "api/routes.py",
  line: 3,
  confidence: 0.6,
  methodCompatibility: "Exact",
  pathCompatibility: "VariableAligned",
  reasons: ["MethodExact", "ClientValueUnknown(2)"],
};

describe("grouping gaps by reason, then file", () => {
  it("groups unsupported requests by their reason code", () => {
    const groups = groupByReason([
      decision({ unsupportedReason: "ClientPrefixUnresolved", clientFile: "a.ts", clientLine: 9 }),
      decision({ unsupportedReason: "ClientPrefixUnresolved", clientFile: "a.ts", clientLine: 2 }),
      decision({ unsupportedReason: "ClientPrefixUnresolved", clientFile: "b.ts" }),
      decision({ unsupportedReason: "ClientTargetsAbsoluteHost" }),
    ]);
    expect(groups.map((g) => [g.key, g.count])).toEqual([
      ["ClientPrefixUnresolved", 3],
      ["ClientTargetsAbsoluteHost", 1],
    ]);
    expect(groups[0]?.files.map((f) => [f.file, f.items.map((d) => d.clientLine)])).toEqual([
      ["a.ts", [2, 9]],
      ["b.ts", [1]],
    ]);
    expect(groups[0]?.title).toBe("Unknown start of the address");
  });

  it("separates ambiguity with several candidates from ambiguity with one", () => {
    expect(reasonOf(decision({ status: "ambiguous", candidates: [candidate, candidate] })).key).toBe("ambiguous:several");
    expect(reasonOf(decision({ status: "ambiguous", candidates: [candidate] })).key).toBe("ambiguous:unverified");
    expect(reasonOf(decision({ status: "ambiguous" })).key).toBe("ambiguous:none");
    expect(reasonOf(decision({ status: "no-match" })).key).toBe("no-match");
  });

  it("gives a default as the reason only when the resolver does (#328)", () => {
    const prefixDefaults = [{ setting: "settings.API", value: "/api", file: "app/config.py", line: 4, kind: "setting" }];
    const onDefault = { ...candidate, prefixDefaults };
    const candidates = [onDefault, onDefault, { ...candidate, route: "GET /{path*}" }];
    expect(reasonOf(decision({ status: "ambiguous", candidates })).key).toBe("ambiguous:several");
    expect(reasonOf(decision({ status: "ambiguous", candidates, provedRivalOfDefault: true })).key).toBe("ambiguous:default");
  });

  it("conserves every request", () => {
    const input = Array.from({ length: 700 }, (_, i) =>
      decision({ clientFile: `f${i % 37}.ts`, clientLine: i, unsupportedReason: i % 3 === 0 ? "ClientPathNotCanonical" : "ClientPrefixUnresolved" }),
    );
    const groups = groupByReason(input);
    const out = groups.flatMap((g) => g.files.flatMap((f) => f.items));
    expect(out).toHaveLength(700);
    expect(groups.reduce((n, g) => n + g.count, 0)).toBe(700);
  });
});

describe("diagnostics by file", () => {
  it("groups every diagnostic by file, most first, in line order", () => {
    const diag = (file: string, line: number): FileDiagnostic => ({ file, line, severity: "error", kind: "syntax", message: "m" });
    const groups = groupDiagnostics([diag("a.py", 5), diag("b.py", 1), diag("a.py", 2), diag("c.py", 1), diag("b.py", 9), diag("a.py", 1)]);
    expect(groups.map((g) => [g.file, g.items.map((d) => d.line)])).toEqual([
      ["a.py", [1, 2, 5]],
      ["b.py", [1, 9]],
      ["c.py", [1]],
    ]);
  });
});

describe("shownText", () => {
  it("says how many of how many", () => {
    expect(shownText(25, 1204, "requests")).toBe("Showing 25 of 1,204 requests");
    expect(shownText(3, 3, "files")).toBe("All 3 files shown");
  });
});
