#!/usr/bin/env node
"use strict";

// Tests for the merge-base lookup that picks the review's "before" tree (#191).
//
// The GitHub API is stubbed at `fetch`, the boundary this code owns. The
// workflow itself cannot run here, so its wiring is checked as text: which
// output each checkout reads, and in what order the steps run. Whether the
// review is right on a real pull request is established on one, as for the
// comment upsert.

const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const { compareUrl, mergeBaseFrom, isTransient, findMergeBase } = require("./merge-base.js");

let failures = 0;
async function test(name, fn) {
  try {
    await fn();
    console.log(`ok   ${name}`);
  } catch (error) {
    failures += 1;
    console.error(`FAIL ${name}\n     ${error.message}`);
  }
}

/// Records every request instead of making one.
function stubFetch(responses) {
  const calls = [];
  global.fetch = async (url, options) => {
    calls.push({ url, method: options.method, headers: options.headers });
    const next = responses.shift();
    if (!next) {
      throw new Error(`unexpected request: ${options.method} ${url}`);
    }
    if (next.networkError) {
      throw new TypeError("fetch failed");
    }
    return {
      ok: next.status < 400,
      status: next.status,
      json: async () => next.body,
      text: async () => JSON.stringify(next.body ?? {}),
    };
  };
  return calls;
}

// The three commits of #191's reproduction: the PR branched from MERGE, `main`
// then moved to TIP (adding `/api/users`), and the PR's head is HEAD (adding
// `/api/items`).
const MERGE = "a".repeat(40);
const TIP = "b".repeat(40);
const HEAD = "c".repeat(40);
const API = "https://api.github.com";

/// A compare response as GitHub returns it, cut to the fields that matter.
function compared(status, mergeBase) {
  return { status, merge_base_commit: { sha: mergeBase }, ahead_by: 1, behind_by: 1 };
}

/// The workflow as steps: each `- name:` entry under `steps:` with its text.
function workflowSteps() {
  const file = path.join(__dirname, "..", "workflows", "architecture-review.yml");
  const text = fs.readFileSync(file, "utf8");
  const steps = [];
  for (const line of text.split("\n")) {
    if (/^ {6}- /.test(line)) {
      steps.push(line);
    } else if (steps.length > 0) {
      steps[steps.length - 1] += `\n${line}`;
    }
  }
  return steps;
}

function stepIndex(steps, name) {
  const index = steps.findIndex((s) => s.includes(`name: ${name}`));
  assert.notStrictEqual(index, -1, `no step named "${name}"`);
  return index;
}

async function run() {
  // ── The merge base, not the base branch tip (#191) ───────────────────

  await test("a pull request behind main is compared with its merge base, not main's tip", () => {
    // The reproduction: main moved on, so base and head have diverged.
    const { sha, status } = mergeBaseFrom(compared("diverged", MERGE), { base: TIP, head: HEAD });
    assert.strictEqual(status, "diverged");
    assert.strictEqual(sha, MERGE);
    assert.notStrictEqual(sha, TIP, "main's tip carries other pull requests' work");
  });

  await test("an up-to-date pull request is compared with the base, as before", () => {
    const { sha } = mergeBaseFrom(compared("ahead", TIP), { base: TIP, head: HEAD });
    assert.strictEqual(sha, TIP);
  });

  await test("a head already contained in the base is compared with itself", () => {
    const { sha } = mergeBaseFrom(compared("behind", HEAD), { base: TIP, head: HEAD });
    assert.strictEqual(sha, HEAD);
  });

  await test("identical commits are their own merge base", () => {
    const { sha } = mergeBaseFrom(compared("identical", TIP), { base: TIP, head: TIP });
    assert.strictEqual(sha, TIP);
  });

  // ── Refusals: any doubt fails the run rather than reviewing the wrong tree ──

  await test("refuses a response with no merge base", () => {
    assert.throws(() => mergeBaseFrom({ status: "diverged" }, { base: TIP, head: HEAD }), /merge base/);
    assert.throws(() => mergeBaseFrom(null, { base: TIP, head: HEAD }), /merge base/);
  });

  await test("refuses a merge base that is not a full commit id", () => {
    for (const bad of ["abc123", MERGE.toUpperCase(), `${MERGE}\nsha=${TIP}`, `${MERGE} `, 42]) {
      assert.throws(
        () => mergeBaseFrom(compared("diverged", bad), { base: TIP, head: HEAD }),
        /merge base/,
        `accepted ${JSON.stringify(bad)}`,
      );
    }
  });

  await test("refuses a merge base that contradicts the status", () => {
    const cases = [
      ["ahead", MERGE], // the head contains the base, so the base is the merge base
      ["behind", MERGE], // the base contains the head, so the head is
      ["diverged", TIP], // neither contains the other, so it is neither
      ["diverged", HEAD],
      ["identical", MERGE],
    ];
    for (const [status, sha] of cases) {
      assert.throws(
        () => mergeBaseFrom(compared(status, sha), { base: TIP, head: HEAD }),
        /does not fit/,
        `accepted ${status} with ${sha}`,
      );
    }
    assert.throws(
      () => mergeBaseFrom(compared("identical", TIP), { base: TIP, head: HEAD }),
      /does not fit/,
      "identical needs the base and head to be the same commit",
    );
  });

  await test("refuses an unknown status", () => {
    assert.throws(
      () => mergeBaseFrom(compared("unrelated", MERGE), { base: TIP, head: HEAD }),
      /unknown status/,
    );
  });

  await test("refuses a commit that is not a full id before building the URL", () => {
    assert.throws(() => compareUrl({ api: API, repository: "o/r", base: "main", head: HEAD }), /base/);
    assert.throws(() => compareUrl({ api: API, repository: "o/r", base: TIP, head: "../x" }), /head/);
    assert.throws(() => compareUrl({ api: API, repository: "o/r", base: TIP, head: undefined }), /head/);
  });

  // ── The request ─────────────────────────────────────────────────────

  await test("asks for the three-dot comparison of base and head, one commit per page", async () => {
    const calls = stubFetch([{ status: 200, body: compared("diverged", MERGE) }]);
    const result = await findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "ghs_secret" });
    assert.strictEqual(result.sha, MERGE);
    assert.strictEqual(calls.length, 1);
    assert.strictEqual(calls[0].method, "GET");
    assert.strictEqual(calls[0].url, `${API}/repos/o/r/compare/${TIP}...${HEAD}?per_page=1`);
    assert.strictEqual(calls[0].headers.authorization, "Bearer ghs_secret");
    assert.ok(!calls[0].url.includes("ghs_secret"), "token in URL");
  });

  await test("a failed comparison fails with GitHub's message and no token", async () => {
    stubFetch([{ status: 404, body: { message: "No common ancestor between base and head." } }]);
    await assert.rejects(
      findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "ghs_secret" }),
      (error) =>
        /404/.test(error.message) &&
        /No common ancestor/.test(error.message) &&
        !error.message.includes("ghs_secret"),
    );
  });

  await test("a transient failure is retried once, then the answer is used", async () => {
    for (const first of [{ status: 502, body: { message: "Server Error" } }, { status: 429, body: {} }, { networkError: true }]) {
      const calls = stubFetch([first, { status: 200, body: compared("diverged", MERGE) }]);
      const result = await findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "ghs_secret", retryDelayMs: 0 });
      assert.strictEqual(result.sha, MERGE, `after ${JSON.stringify(first)}`);
      assert.strictEqual(calls.length, 2);
      assert.strictEqual(calls[0].url, calls[1].url, "the retry asks the same question");
    }
  });

  await test("a second transient failure fails the run, with no third try", async () => {
    const calls = stubFetch([
      { status: 503, body: { message: "Unavailable" } },
      { status: 502, body: { message: "Bad Gateway" } },
    ]);
    await assert.rejects(
      findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "ghs_secret", retryDelayMs: 0 }),
      (error) => /502/.test(error.message) && !error.message.includes("ghs_secret"),
    );
    assert.strictEqual(calls.length, 2);
  });

  await test("a failure that would recur is not retried", async () => {
    for (const status of [401, 403, 404, 422]) {
      const calls = stubFetch([{ status, body: { message: "no" } }]);
      await assert.rejects(
        findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "t", retryDelayMs: 0 }),
        new RegExp(String(status)),
      );
      assert.strictEqual(calls.length, 1, `retried a ${status}`);
    }
    assert.ok(isTransient(500) && isTransient(502) && isTransient(429));
    assert.ok(!isTransient(404) && !isTransient(403));
  });

  await test("a retried answer is still checked against its status", async () => {
    stubFetch([{ status: 502, body: {} }, { status: 200, body: compared("ahead", MERGE) }]);
    await assert.rejects(
      findMergeBase({ api: API, repository: "o/r", base: TIP, head: HEAD, token: "t", retryDelayMs: 0 }),
      /does not fit/,
    );
  });

  await test("the command writes only the merge base to the step output", () => {
    // Run as the workflow runs it, with `fetch` stubbed by a preload so no
    // request leaves the machine.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cartograph-merge-base-"));
    const output = path.join(dir, "output");
    const preload = path.join(dir, "stub.js");
    fs.writeFileSync(
      preload,
      `global.fetch = async () => ({ ok: true, status: 200, json: async () => (${JSON.stringify(
        compared("diverged", MERGE),
      )}) });\n`,
    );
    try {
      const result = spawnSync(process.execPath, ["--require", preload, path.join(__dirname, "merge-base.js")], {
        env: {
          ...process.env,
          GITHUB_TOKEN: "ghs_secret",
          GITHUB_REPOSITORY: "o/r",
          BASE_SHA: TIP,
          HEAD_SHA: HEAD,
          GITHUB_OUTPUT: output,
        },
        encoding: "utf8",
      });
      assert.strictEqual(result.status, 0, result.stderr);
      assert.strictEqual(fs.readFileSync(output, "utf8"), `sha=${MERGE}\n`);
      assert.ok(!result.stdout.includes("ghs_secret") && !result.stderr.includes("ghs_secret"));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // ── The workflow's wiring ───────────────────────────────────────────

  await test("the analysed base tree is the merge base (#191)", () => {
    const steps = workflowSteps();
    const analysed = steps[stepIndex(steps, "Check out the base tree to analyse")];
    assert.ok(
      analysed.includes("ref: ${{ steps.mergebase.outputs.sha }}"),
      "the base tree to analyse must be checked out at the merge base",
    );
    assert.ok(!analysed.includes("steps.pr.outputs.base"), "not at the base branch tip");
  });

  await test("the binary is still built from the trusted base commit", () => {
    const steps = workflowSteps();
    const built = steps[stepIndex(steps, "Check out the base commit (trusted; this is what gets built)")];
    assert.ok(built.includes("ref: ${{ steps.pr.outputs.base }}"));
    assert.ok(!built.includes("path:"), "the trusted checkout is the workspace that gets built");
  });

  await test("the merge base is looked up from the trusted checkout, for the verified head", () => {
    const steps = workflowSteps();
    const lookup = stepIndex(steps, "Find the merge base");
    const text = steps[lookup];
    assert.ok(text.includes("id: mergebase"));
    assert.ok(text.includes("run: node .github/scripts/merge-base.js"));
    assert.ok(text.includes("BASE_SHA: ${{ steps.pr.outputs.base }}"));
    assert.ok(text.includes("HEAD_SHA: ${{ github.event.workflow_run.head_sha }}"));
    assert.ok(text.includes("if: steps.pr.outputs.found == 'true'"));
    // The script comes from the trusted checkout and runs on setup-node's Node,
    // and its answer must exist before the tree it names is checked out.
    assert.ok(lookup > stepIndex(steps, "Check out the base commit (trusted; this is what gets built)"));
    assert.ok(lookup > steps.findIndex((s) => s.includes("actions/setup-node")));
    assert.ok(lookup < stepIndex(steps, "Check out the base tree to analyse"));
  });

  if (failures > 0) {
    console.error(`\n${failures} test(s) failed`);
    process.exit(1);
  }
  console.log("\nall merge-base tests passed");
}

run();
