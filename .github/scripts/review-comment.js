#!/usr/bin/env node
"use strict";

// Posts Cartograph's architecture review onto a pull request.
//
// The binary produced the review; this only delivers it. Analysis and
// rendering live in Rust (RULE 002, and M14's Action "runs the binary in the
// user's own CI" per ROADMAP.md), so nothing here reads a graph, computes a
// diff, or formats a table. It reads text on disk, decides whether a comment
// already exists, and issues one HTTP request.
//
// Dependency-free on purpose, exactly like `npm/bin/cartograph.js`: a comment
// upsert does not justify a framework, and a workflow with no lockfile cannot
// have one poisoned. Node 20 supplies `fetch`.

const fs = require("fs");

/// Hidden in rendered Markdown, stable across runs, and specific enough that
/// it cannot collide with something a person wrote. This is the whole basis of
/// idempotency: find this, update that comment; otherwise create one.
const MARKER = "<!-- cartograph-architecture-review -->";

/// The account the workflow posts as. `GITHUB_TOKEN` writes as
/// `github-actions[bot]`; a workflow that posts with another identity names it
/// in `REVIEW_AUTHOR`. A person cannot register this login: GitHub logins
/// cannot contain `[`.
const DEFAULT_AUTHOR = "github-actions[bot]";

/// GitHub refuses a comment body over 65,536 characters. Posting one is a hard
/// failure, so the review is trimmed to fit rather than the run breaking.
const GITHUB_COMMENT_LIMIT = 65536;

/// Room kept for the marker and the truncation notice, so trimming can never
/// itself push the body back over the limit.
const RESERVE = 1024;

/// Finds Cartograph's own comment among a page of issue comments.
///
/// A comment is ours when it carries the marker *and* was written by the
/// account the workflow posts as. The marker alone is not enough: it renders
/// as nothing, so anyone who can comment on a pull request can plant it, and a
/// comment adopted on the marker alone would put the review under their name,
/// or leave the pull request with no accurate review at all (#120). The author
/// is passed in rather than fixed here, because the posting identity is the
/// workflow's to state. Prose never matches, so a person quoting the review is
/// not mistaken for it. The lowest id wins so that a duplicate created by some
/// earlier mishap resolves to the same comment on every subsequent run rather
/// than alternating between them.
function findReviewComment(comments, author = DEFAULT_AUTHOR) {
  const mine = comments.filter(
    (c) =>
      typeof c.body === "string" &&
      c.body.includes(MARKER) &&
      c.user != null &&
      c.user.login === author,
  );
  if (mine.length === 0) {
    return null;
  }
  return mine.reduce((lowest, c) => (c.id < lowest.id ? c : lowest));
}

/// Fits a review inside GitHub's comment limit without breaking Markdown.
///
/// Whole lines are kept or dropped, never split. Every table row is one line,
/// so a row can never be cut in half and silently misalign the columns after
/// it. What is dropped is always a suffix, which keeps the result deterministic
/// for a given review.
///
/// A truncated comment says so. Silently showing a shorter review would let a
/// reader conclude a relationship was not reported when it merely did not fit.
function fitToLimit(review, limit = GITHUB_COMMENT_LIMIT) {
  const body = `${MARKER}\n${review}`;
  if (body.length <= limit) {
    return { body, truncated: false, omitted: 0 };
  }

  const lines = review.split("\n");
  const budget = limit - MARKER.length - RESERVE;
  const kept = [];
  let used = 0;

  for (const line of lines) {
    // +1 for the newline this line will be joined with.
    if (used + line.length + 1 > budget) {
      break;
    }
    kept.push(line);
    used += line.length + 1;
  }

  const omitted = lines.length - kept.length;
  const notice =
    `\n> **This review was shortened.** ${omitted} more ` +
    `${omitted === 1 ? "line was" : "lines were"} omitted because GitHub ` +
    `limits a comment to ${GITHUB_COMMENT_LIMIT} characters. Run ` +
    "`cartograph diff <before> <after> --markdown` locally for the whole review.\n";

  return {
    body: `${MARKER}\n${kept.join("\n")}\n${notice}`,
    truncated: true,
    omitted,
  };
}

/// One GitHub REST call, with the token supplied by the caller.
///
/// The token is read from the environment and placed in a header. It is never
/// logged, never interpolated into a message, and never written to a file
/// (RULE 015). A failing request reports its status and GitHub's message, both
/// of which are safe to print; the request body is not echoed.
async function request(method, url, token, body) {
  const response = await fetch(url, {
    method,
    headers: {
      accept: "application/vnd.github+json",
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      "user-agent": "cartograph-architecture-review",
      "x-github-api-version": "2022-11-28",
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });

  if (!response.ok) {
    const detail = await response.text().catch(() => "");
    let message = "";
    try {
      message = JSON.parse(detail).message ?? "";
    } catch {
      message = "";
    }
    throw new Error(
      `GitHub API ${method} ${redact(url)} failed: ${response.status}` +
        (message ? ` — ${message}` : ""),
    );
  }

  return response.status === 204 ? null : response.json();
}

/// Removes anything credential-shaped from a URL before it reaches a log.
///
/// The URLs used here carry none, but a URL is exactly the kind of value that
/// acquires a query parameter later, and a redaction added afterwards is one
/// that was missing when it mattered.
function redact(url) {
  return String(url).replace(/([?&](?:access_token|token)=)[^&]*/gi, "$1REDACTED");
}

/// Comments GitHub returns per page; 100 is the most it allows.
const COMMENT_PAGE_SIZE = 100;

/// Pages read before the search gives up: 3,000 comments. A pull request
/// longer than that gets a new review comment, and the run says why.
const MAX_COMMENT_PAGES = 30;

/// Finds the review comment, reading the pull request's comments oldest first,
/// one page at a time, until it appears or the comments run out (#169).
///
/// Our own comment is usually on the first page, since the review is posted
/// when the pull request opens, so this is one request in the common case.
async function findOwnComment({ base, pull, token, author, maxPages = MAX_COMMENT_PAGES }) {
  for (let page = 1; page <= maxPages; page += 1) {
    const comments = await request(
      "GET",
      `${base}/issues/${pull}/comments?per_page=${COMMENT_PAGE_SIZE}&page=${page}`,
      token,
    );
    // A comment carrying the marker under any other author is left alone, and
    // the review is posted as a comment of our own.
    const existing = findReviewComment(comments, author);
    if (existing) {
      return { existing, capped: false };
    }
    if (!Array.isArray(comments) || comments.length < COMMENT_PAGE_SIZE) {
      return { existing: null, capped: false };
    }
  }
  return { existing: null, capped: true };
}

/// Creates or updates the review comment.
async function upsert({
  api,
  repository,
  pull,
  token,
  review,
  author = DEFAULT_AUTHOR,
  maxPages = MAX_COMMENT_PAGES,
}) {
  const { body, truncated, omitted } = fitToLimit(review);
  const base = `${api}/repos/${repository}`;

  const { existing, capped } = await findOwnComment({ base, pull, token, author, maxPages });

  if (existing) {
    await request("PATCH", `${base}/issues/comments/${existing.id}`, token, {
      body,
    });
    return { action: "updated", id: existing.id, truncated, omitted, capped };
  }

  const created = await request(
    "POST",
    `${base}/issues/${pull}/comments`,
    token,
    { body },
  );
  return { action: "created", id: created.id, truncated, omitted, capped };
}

async function main() {
  const token = process.env.GITHUB_TOKEN;
  const repository = process.env.GITHUB_REPOSITORY;
  const pull = process.env.PR_NUMBER;
  const file = process.env.REVIEW_FILE;
  const api = process.env.GITHUB_API_URL || "https://api.github.com";
  const author = process.env.REVIEW_AUTHOR || DEFAULT_AUTHOR;

  for (const [name, value] of [
    ["GITHUB_TOKEN", token],
    ["GITHUB_REPOSITORY", repository],
    ["PR_NUMBER", pull],
    ["REVIEW_FILE", file],
  ]) {
    // Reports which variable is missing, never what any of them contain.
    if (!value) {
      throw new Error(`${name} is not set`);
    }
  }

  const review = fs.readFileSync(file, "utf8");
  const result = await upsert({ api, repository, pull, token, review, author });

  console.log(
    `${result.action} comment ${result.id}` +
      (result.truncated ? ` (shortened; ${result.omitted} lines omitted)` : ""),
  );
  if (result.capped) {
    // Says why a long pull request gained a second review comment, without
    // naming anything from the comments themselves.
    console.log(
      `the first ${MAX_COMMENT_PAGES * COMMENT_PAGE_SIZE} comments did not include the review, so a new one was posted`,
    );
  }
}

module.exports = {
  MARKER,
  DEFAULT_AUTHOR,
  GITHUB_COMMENT_LIMIT,
  COMMENT_PAGE_SIZE,
  MAX_COMMENT_PAGES,
  findReviewComment,
  fitToLimit,
  redact,
  upsert,
};

if (require.main === module) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(1);
  });
}
