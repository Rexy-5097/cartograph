import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { isTestPath } from "./model";

/**
 * Parity between the Explorer's `isTestPath` and the engine's `path-test/1`
 * (`cartograph_pipeline::test_path::classify`).
 *
 * The cases are not written here: they are read from the one shared table the
 * Rust tests read too, so the two implementations cannot be checked against
 * two lists that drift apart. `isTestPath` answers true exactly when the
 * engine answers `test`; `non-test` and `unknown` are both false.
 */

type Expected = "test" | "non-test" | "unknown";

interface Fixture {
  rule: string;
  cases: { path: string | null; expected: Expected; why: string }[];
  backslashInputs: {
    cases: { path: string; normalised: string; expected: Expected; typescriptRaw: boolean }[];
  };
}

const fixture = JSON.parse(
  readFileSync(
    new URL("../../../crates/cartograph-pipeline/tests/fixtures/path-test-1.json", import.meta.url),
    "utf8",
  ),
) as Fixture;

describe("path-test/1 parity with the engine's shared fixture", () => {
  it("reads the table for the rule it checks", () => {
    expect(fixture.rule).toBe("path-test/1");
    expect(fixture.cases.length).toBeGreaterThan(0);
  });

  it("agrees with every shared case", () => {
    const disagreements = fixture.cases
      .filter((c) => isTestPath(c.path ?? undefined) !== (c.expected === "test"))
      .map((c) => `${JSON.stringify(c.path)} expected ${c.expected} (${c.why})`);
    expect(disagreements).toEqual([]);
  });

  it("agrees on the forward-slash form of every backslash input, and records the raw difference", () => {
    for (const c of fixture.backslashInputs.cases) {
      expect(isTestPath(c.normalised), c.normalised).toBe(c.expected === "test");
      expect(isTestPath(c.path), c.path).toBe(c.typescriptRaw);
    }
  });
});
