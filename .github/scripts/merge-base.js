#!/usr/bin/env node
"use strict";

// Finds the commit the architecture review analyses as the "before" tree.
//
// A pull request's change is what its head adds to the commit it branched
// from: the merge base of its base and head. The pulls API reports `base.sha`,
// the tip of the base branch, and once `main` has moved on that tip carries
// other pull requests' work. Diffing the head against it credits the pull
// request with removing everything `main` added since the branch point, and
// with adding everything `main` removed (#191). GitHub's own "Files changed"
// view compares against the merge base, and so does the review.
//
// The merge base comes from GitHub's compare API, which the workflow already
// trusts for the pull request itself; nothing from the pull request runs here.
// The answer is checked for consistency before it is used, and any doubt fails
// the run: a review against the wrong "before" tree is a confident, wrong
// review, which is worse than none. That check catches a response that
// contradicts itself, not one that is consistent and wrong: if the API named
// the base as the merge base of a diverged pair and reported `ahead`, the
// review would quietly compare against the base tip, as it did before #191.
// The compare API is the authority here; the check only guards against
// misreading it.
//
// Dependency-free on purpose, like `review-comment.js`. Node 20 supplies
// `fetch`.

const fs = require("fs");

/// A full Git commit id as GitHub writes it. Anything else is refused: the
/// value is written to `$GITHUB_OUTPUT` and becomes a checkout's `ref`.
const COMMIT = /^[0-9a-f]{40}$/;

/// The URL of the three-dot comparison of `base` and `head`.
///
/// `per_page=1` keeps the commit list to one entry, because only the merge
/// base is read and a long-lived branch could otherwise return hundreds of
/// commits for nothing. Both commits are validated before they reach the URL.
function compareUrl({ api, repository, base, head }) {
  for (const [name, value] of [
    ["base", base],
    ["head", head],
  ]) {
    if (!COMMIT.test(String(value))) {
      throw new Error(`the ${name} commit is not a full commit id`);
    }
  }
  return `${api}/repos/${repository}/compare/${base}...${head}?per_page=1`;
}

/// Reads the merge base out of a compare response, refusing one that does not
/// hold together.
///
/// `status` says how the two commits relate, and each value fixes what the
/// merge base must be. A response that contradicts its own status is refused
/// rather than trusted, so an API change or a truncated body cannot quietly
/// move the review onto some other commit:
///
/// * `identical` and `ahead` (the head contains the base): the merge base is
///   the base, exactly the commit the review compared against before #191.
/// * `behind` (the base contains the head): the merge base is the head, and the
///   review truthfully reports no change.
/// * `diverged` (both moved on): the merge base is neither of them.
function mergeBaseFrom(response, { base, head }) {
  const sha = response?.merge_base_commit?.sha;
  if (typeof sha !== "string" || !COMMIT.test(sha)) {
    throw new Error("the comparison did not name a merge base commit");
  }

  const status = response.status;
  const expected = {
    identical: sha === base && base === head,
    ahead: sha === base,
    behind: sha === head,
    diverged: sha !== base && sha !== head,
  };
  if (!Object.prototype.hasOwnProperty.call(expected, status)) {
    throw new Error("the comparison reported an unknown status");
  }
  if (!expected[status]) {
    throw new Error(
      `the comparison's merge base ${sha} does not fit its status "${status}"`,
    );
  }
  return { sha, status };
}

/// How long to wait before the one retry of a transient failure.
const RETRY_DELAY_MS = 5000;

/// Whether a failed request is worth one more try: GitHub's own errors (5xx)
/// and rate limiting (429). Anything else, such as 404 for commits with no
/// common ancestor, would fail the same way again.
function isTransient(status) {
  return status >= 500 || status === 429;
}

/// One GET of the comparison. Returns the parsed body, or throws an error
/// whose `transient` flag says whether a retry could help.
async function requestComparison(url, token) {
  let response;
  try {
    response = await fetch(url, {
      method: "GET",
      headers: {
        accept: "application/vnd.github+json",
        authorization: `Bearer ${token}`,
        "user-agent": "cartograph-architecture-review",
        "x-github-api-version": "2022-11-28",
      },
    });
  } catch {
    // A network failure. Its message names neither the URL's query nor the
    // token, but only the fact is reported, to be sure.
    const error = new Error("GitHub API GET compare failed: the request did not complete");
    error.transient = true;
    throw error;
  }

  if (!response.ok) {
    const detail = await response.text().catch(() => "");
    let message = "";
    try {
      message = JSON.parse(detail).message ?? "";
    } catch {
      message = "";
    }
    const error = new Error(
      `GitHub API GET compare failed: ${response.status}` +
        (message ? ` — ${message}` : ""),
    );
    error.transient = isTransient(response.status);
    throw error;
  }

  return response.json();
}

/// Asks GitHub for the merge base of `base` and `head`.
///
/// A transient failure is retried once after `retryDelayMs`, so one 502 does
/// not cost a pull request its review until the next push; a second failure,
/// or any other, fails the run. The token goes into a header and nowhere
/// else; a failure reports the HTTP status and GitHub's message, never the
/// request (RULE 015).
async function findMergeBase({ api, repository, base, head, token, retryDelayMs = RETRY_DELAY_MS }) {
  const url = compareUrl({ api, repository, base, head });
  let body;
  try {
    body = await requestComparison(url, token);
  } catch (error) {
    if (!error.transient) {
      throw error;
    }
    console.error(`${error.message}; retrying once`);
    await new Promise((resolve) => setTimeout(resolve, retryDelayMs));
    body = await requestComparison(url, token);
  }
  return mergeBaseFrom(body, { base, head });
}

async function main() {
  const token = process.env.GITHUB_TOKEN;
  const repository = process.env.GITHUB_REPOSITORY;
  const base = process.env.BASE_SHA;
  const head = process.env.HEAD_SHA;
  const output = process.env.GITHUB_OUTPUT;
  const api = process.env.GITHUB_API_URL || "https://api.github.com";

  for (const [name, value] of [
    ["GITHUB_TOKEN", token],
    ["GITHUB_REPOSITORY", repository],
    ["BASE_SHA", base],
    ["HEAD_SHA", head],
    ["GITHUB_OUTPUT", output],
  ]) {
    // Reports which variable is missing, never what any of them contain.
    if (!value) {
      throw new Error(`${name} is not set`);
    }
  }

  const { sha, status } = await findMergeBase({ api, repository, base, head, token });
  fs.appendFileSync(output, `sha=${sha}\n`, "utf8");
  console.log(`base branch commit ${base}, head ${head}: ${status}; merge base ${sha}`);
}

module.exports = {
  COMMIT,
  compareUrl,
  mergeBaseFrom,
  isTransient,
  findMergeBase,
};

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(1);
  });
}
