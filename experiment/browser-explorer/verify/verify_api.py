"""Integration check: the browser API against the CLI's own output.

EXPERIMENTAL (M18; section 8 and the load tests are R-6, ADR-0025 proposed).

Against a server that is already running, with the JSON that
`cartograph <repo> --json` printed for the same repository at the same commit:

    python -B verify_api.py http://127.0.0.1:PORT TOKEN path/to/summary.json

Or let the script start and stop the server itself. It then runs one
reanalysis first, so the stale-selection checks have an earlier analysis to
refuse, and it can sample the server's operating-system thread count:

    python -B verify_api.py serve path/to/cartograph-serve.exe REPO [--cli summary.json]
        [--load] [--burst] [--record out.json]

    python -B verify_api.py synth DIR      # writes the synthetic repositories

Checks, each printed PASS or FAIL:

1. Counts: /api/report totals and /api/analysis summary equal the CLI JSON.
2. No invented relationship: every edge the browser draws (scene) is an edge
   of the CLI's graph with the same id, endpoints and kind, and none is
   missing.
3. Node identity: every scene node is a CLI node with the same id, kind and
   name.
4. Evidence: a sample of edges' evidence equals the CLI edge's evidence,
   provenance, confidence, file and line.
5. Stale selection: a lookup with an earlier analysis id is refused (409).
6. Invalid requests: missing parameters (400), unknown edge/node (404), wrong
   method (405), unknown endpoint (404), no token (401), foreign Host (421),
   foreign Origin (403), source outside the analysis (404).
7. Latency: median and p95 of evidence and node lookups.
8. Overview (R-6): the tree's counts against /api/report; the default tree is
   cached; the initial cut is servable; per-kind conservation of cuts; one
   start set for every way of writing it; members pages tile `total`; stale
   (409), unknown group (404), unclosed cut (400), the element cap and the
   relationship guard with their structured fields; the request-target
   boundary and the 16 KiB head backstop; 401, 403, 421 and 405 on the three
   routes; every observed (kind, status) against the approved table; and
   response bytes and latency for each route.

With `--load` (test 50 and the first half of test 60, meant for Airflow):
3 concurrent clients send 40 valid cuts each, then 3 concurrent clients page
every start-set key; no 503 is allowed. With `--burst` (the second half of
test 60, meant for `synth`'s `members` repository): a burst of 32 members
requests on its 100,000-member key gets only 200 or `503 busy`, with complete
bodies, and the server's thread count is sampled throughout.

Without the CLI JSON, sections 1-7 are skipped and section 8 runs alone.
Uses only the standard library; it reads the repository through the API,
never directly (`synth` only writes the synthetic repositories).
"""

import http.client
import json
import os
import random
import re
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

# The approved R-6 values (R-6 report, section 12.6). The tree advertises the
# server's own; section 8 checks that they are these.
LIMITS = {
    "maxCutElements": 2000,
    "startSetCeiling": 5000,
    "maxMembersPage": 500,
    "maxCutRelationships": 10000,
    "maxRequestTarget": 12288,
    "maxTreeBytes": 32 * 1024 * 1024,
}
MAX_HEAD = 16 * 1024

# Every overview error kind and its approved status (R6-D5, D6, D10, D15).
APPROVED = {
    "bad-request": 400,
    "selection-too-long": 400,
    "noAnalysis": 409,
    "staleSelection": 409,
    "noOverview": 409,
    "repositoryTooWide": 409,
    "repositoryTooDense": 409,
    "overviewTooLarge": 409,
    "cutTooLarge": 400,
    "cutTooDense": 400,
    "invalidCut": 400,
    "invalidMembersQuery": 400,
    "unknownGroup": 404,
    "unknownNode": 404,
    "busy": 503,
    "internal": 500,
}


class Api:
    """One server: requests with the session header, timed."""

    def __init__(self, base, token):
        url = urllib.parse.urlparse(base)
        self.host, self.port, self.token = url.hostname, url.port, token

    def raw(self, method, path, headers=None, token_header=True):
        """(status, headers, body bytes, milliseconds)."""
        conn = http.client.HTTPConnection(self.host, self.port, timeout=120)
        h = {"Host": f"{self.host}:{self.port}"}
        if token_header:
            h["X-Cartograph-Session"] = self.token
        h.update(headers or {})
        start = time.perf_counter()
        conn.request(method, path, headers=h)
        r = conn.getresponse()
        body = r.read()
        ms = (time.perf_counter() - start) * 1000
        conn.close()
        return r.status, {k.lower(): v for k, v in r.getheaders()}, body, ms

    def request(self, method, path, headers=None, token_header=True):
        status, _, body, _ = self.raw(method, path, headers, token_header)
        return status, (json.loads(body) if body else None)

    def get(self, path):
        return self.raw("GET", path)

    def send_bytes(self, data):
        """Writes raw bytes and reads the whole reply (status, body)."""
        with socket.create_connection((self.host, self.port), timeout=60) as s:
            s.sendall(data)
            chunks = []
            while True:
                chunk = s.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        reply = b"".join(chunks)
        head, _, body = reply.partition(b"\r\n\r\n")
        return int(head[9:12]), body


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, round(p * (len(xs) - 1)))]


def summary_ms(xs):
    if not xs:
        return "n=0"
    return f"median {statistics.median(xs):.1f}, p95 {pct(xs, 0.95):.1f}, max {max(xs):.1f} ms (n={len(xs)})"


class Checks:
    def __init__(self):
        self.failures = 0
        self.record = {"checks": 0, "failures": [], "info": {}, "statuses": {}}

    def check(self, name, ok, detail=""):
        print(("PASS " if ok else "FAIL ") + name + (f" — {detail}" if detail else ""))
        self.record["checks"] += 1
        if not ok:
            self.failures += 1
            self.record["failures"].append(name)

    def info(self, key, value):
        print(f"INFO {key}: {value}")
        self.record["info"][key] = value

    def saw(self, kind, status):
        """Records an observed error (kind, status) for the approved table."""
        self.record["statuses"].setdefault(kind, set()).add(status)


# ---------------------------------------------------------------------------
# Sections 1-7: the M18 checks, unchanged in substance.


def existing_checks(api, cli, c):
    check = c.check
    request = api.request
    port = api.port

    status, st = request("GET", "/api/status")
    check("status reachable", status == 200, str(st))
    analysis = st["analysis"]

    _, payload = request("GET", "/api/analysis")
    _, report = request("GET", "/api/report")
    check(
        "payload and report belong to one analysis",
        payload["analysis"] == report["analysis"] == analysis,
        f"{payload['analysis']} / {report['analysis']} / {analysis}",
    )

    # 1. Counts.
    s = cli["summary"]
    t = report["totals"]
    pairs = {
        "files": (t["files"], s.get("files")),
        "nodes": (t["nodes"], len(cli["nodes"])),
        "edges": (t["edges"], len(cli["edges"])),
        "scene nodes": (len(payload["scene"]["nodes"]), len(cli["nodes"])),
        "scene edges": (len(payload["scene"]["edges"]), len(cli["edges"])),
        "summary nodes": (payload["summary"]["nodes"], len(cli["nodes"])),
        "summary edges": (payload["summary"]["edges"], len(cli["edges"])),
    }
    # Report field -> CLI summary field. Every one must be present: a missing
    # key is a failure, not a skip, so a renamed field cannot pass silently.
    cli_names = {
        "routes": "routes_observed",
        "http_observations": "http_observed",
        "orm_models": "orm_models",
        "orm_tables": "tables_resolved",
        "symbols": "symbols",
        "ambiguous": "ambiguous",
        "no_match": "no_match",
        "unsupported": "unsupported",
        "http_call_edges": "http_call_edges",
        "client_call_edges": "client_call_edges",
        "orm_edges": "orm_edges",
        "cross_language_edges": "cross_language_edges",
        "diagnostics": "diagnostics",
        "files_failed": "files_failed",
    }
    for key, cli_key in cli_names.items():
        pairs[key] = (t.get(key), s.get(cli_key, "<missing in CLI JSON>"))
    for key, (ours, theirs) in pairs.items():
        check(f"count {key}", ours == theirs, f"browser {ours}, CLI {theirs}")

    # 2 and 3. Identity of what is drawn.
    cli_edges = {e["id"]: e for e in cli["edges"]}
    cli_nodes = {n["id"]: n for n in cli["nodes"]}
    bad_edges = [
        e
        for e in payload["scene"]["edges"]
        if e["id"] not in cli_edges
        or (cli_edges[e["id"]]["source"], cli_edges[e["id"]]["target"], cli_edges[e["id"]]["kind"])
        != (e["source"], e["target"], e["kind"])
    ]
    check(
        "every drawn edge is a CLI edge (id, endpoints, kind)",
        not bad_edges,
        f"{len(bad_edges)} mismatched of {len(payload['scene']['edges'])}",
    )
    missing = set(cli_edges) - {e["id"] for e in payload["scene"]["edges"]}
    check("no CLI edge is missing from the drawing", not missing, f"{len(missing)} missing")
    bad_nodes = [
        n
        for n in payload["scene"]["nodes"]
        if n["id"] not in cli_nodes or (cli_nodes[n["id"]]["kind"], cli_nodes[n["id"]]["name"]) != (n["kind"], n["label"])
    ]
    check(
        "every drawn node is a CLI node (id, kind, name)",
        not bad_nodes,
        f"{len(bad_nodes)} mismatched of {len(payload['scene']['nodes'])}",
    )
    located = {n["id"]: n for n in report["nodes"]}
    bad_loc = [
        i
        for i, n in cli_nodes.items()
        if located.get(i, {}).get("file") != n.get("file") or located.get(i, {}).get("line") != n.get("line")
    ]
    check("report node locations equal CLI node file and line", not bad_loc, f"{len(bad_loc)} differ")

    # 4. Evidence equals the CLI's, on a deterministic sample.
    sample = sorted(cli_edges)[:: max(1, len(cli_edges) // 60)]
    latencies, mismatched = [], []
    for edge_id in sample:
        start = time.perf_counter()
        status, record = request("GET", f"/api/evidence?analysis={analysis}&edge={edge_id}")
        latencies.append((time.perf_counter() - start) * 1000)
        e = cli_edges[edge_id]
        if status != 200 or (
            record["evidence"],
            record["provenance"],
            round(record["confidence"], 4),
            record["location"]["file"],
            record["location"]["line"],
        ) != (e["evidence"], e["provenance"], round(e["confidence"], 4), e["file"], e["line"]):
            mismatched.append(edge_id)
    check(f"evidence equals CLI evidence on {len(sample)} sampled edges", not mismatched, f"mismatched: {mismatched[:5]}")

    node_lat = []
    for node_id in sorted(cli_nodes)[:: max(1, len(cli_nodes) // 40)]:
        start = time.perf_counter()
        request("GET", f"/api/node?analysis={analysis}&node={node_id}")
        node_lat.append((time.perf_counter() - start) * 1000)

    # 5. Stale selection.
    if analysis > 1 and sample:
        status, err = request("GET", f"/api/evidence?analysis={analysis - 1}&edge={sample[0]}")
        check(
            "an earlier analysis id is refused as stale",
            status == 409 and err.get("kind") == "staleSelection",
            f"{status} {err}",
        )
    else:
        print("SKIP stale check (only one analysis so far; refresh first)")

    # 6. Invalid requests.
    some_file = next(n["file"] for n in cli["nodes"] if n.get("file"))
    cases = [
        ("missing parameters", "GET", "/api/evidence", {}, True, 400),
        ("unknown edge", "GET", f"/api/evidence?analysis={analysis}&edge=999999999", {}, True, 404),
        ("unknown node", "GET", f"/api/node?analysis={analysis}&node=999999999", {}, True, 404),
        ("wrong method", "POST", "/api/evidence", {}, True, 405),
        ("unknown endpoint", "GET", "/api/files", {}, True, 404),
        ("no token", "GET", "/api/status", {}, False, 401),
        ("foreign Host", "GET", "/api/status", {"Host": f"evil.example:{port}"}, True, 421),
        ("foreign Origin", "GET", "/api/status", {"Origin": "http://evil.example"}, True, 403),
        (
            "source outside the analysis",
            "GET",
            f"/api/source?analysis={analysis}&file=..%2F..%2Fsecret.txt",
            {},
            True,
            404,
        ),
        ("source not cited", "GET", f"/api/source?analysis={analysis}&file=README.md", {}, True, 404),
        (
            "source cited",
            "GET",
            f"/api/source?analysis={analysis}&file={urllib.parse.quote(some_file, safe='')}&line=1",
            {},
            True,
            200,
        ),
        ("static traversal", "GET", "/../Cargo.toml", {}, True, 404),
    ]
    for name, method, path, headers, with_token, expected in cases:
        status, _ = request(method, path, headers, with_token)
        check(f"invalid request: {name} -> {expected}", status == expected, f"got {status}")

    c.info("evidence lookup ms", summary_ms(latencies))
    c.info("node lookup ms", summary_ms(node_lat))


# ---------------------------------------------------------------------------
# Section 8: the Architecture Overview routes.


def endpoint_param(endpoint, index_of):
    """`g<GroupIndex>` or `n<NodeId>`, from a wire Endpoint."""
    if endpoint["type"] == "group":
        return f"g{index_of[endpoint['id']]}"
    return f"n{endpoint['id']}"


def members_path(analysis, key, index_of, tests, offset, limit):
    return (
        f"/api/overview/members?analysis={analysis}&kind={key['kind']}"
        f"&from={endpoint_param(key['from'], index_of)}&to={endpoint_param(key['to'], index_of)}"
        f"&tests={tests}&offset={offset}&limit={limit}"
    )


def conservation(cut):
    """Per-kind conservation of a CutResult: a list of violations (13.1 K-rules)."""
    bad = []
    agg, hidden, internal, internal_hidden = {}, {}, {}, {}
    for a in cut["aggregates"]:
        agg[a["kind"]] = agg.get(a["kind"], 0) + a["count"]
        hidden[a["kind"]] = hidden.get(a["kind"], 0) + a["hidden"]
    for h in cut["hiddenRelationships"]:
        hidden[h["kind"]] = hidden.get(h["kind"], 0) + h["hidden"]
    for i in cut["summary"]["internal"]:
        internal[i["kind"]] = internal.get(i["kind"], 0) + i["count"]
        internal_hidden[i["kind"]] = internal_hidden.get(i["kind"], 0) + i["hidden"]
    for k in cut["summary"]["perKind"]:
        kind = k["kind"]
        if k["total"] != k["excluded"] + k["aggregated"] + k["internal"]:
            bad.append(f"{kind}: total != excluded + aggregated + internal")
        if k["aggregated"] != agg.get(kind, 0):
            bad.append(f"{kind}: aggregated {k['aggregated']} != sum of aggregate counts {agg.get(kind, 0)}")
        if k["internal"] != internal.get(kind, 0):
            bad.append(f"{kind}: internal {k['internal']} != sum of internal entries {internal.get(kind, 0)}")
        if k["excluded"] != hidden.get(kind, 0) + internal_hidden.get(kind, 0):
            bad.append(f"{kind}: excluded {k['excluded']} != hidden {hidden.get(kind, 0) + internal_hidden.get(kind, 0)}")
    return bad


def cut_of_length(analysis, length):
    """A start-set cut target of exactly `length` bytes, padded with index 0."""
    target = f"/api/overview/cut?analysis={analysis}&tests=include&expanded=0"
    while len(target) + 2 <= length:
        target += ",0"
    if len(target) < length:
        target = target.replace("expanded=0", "expanded=00", 1)
    assert len(target) == length
    return target


def overview_checks(api, c):
    check = c.check
    _, st = api.request("GET", "/api/status")
    analysis = st["analysis"]
    _, report = api.request("GET", "/api/report")
    totals = report["totals"]
    sizes = {}

    def timed(path, runs=5):
        """The last reply, and the median latency of `runs` requests."""
        times = []
        for _ in range(runs):
            s, h, b, ms = api.get(path)
            times.append(ms)
        return s, h, b, statistics.median(times)

    def refused(name, path, status, kind, method="GET"):
        s, h, b, _ = api.raw(method, path)
        body = json.loads(b) if b else {}
        c.saw(body.get("kind"), s)
        check(f"overview: {name} -> {status} {kind}", s == status and body.get("kind") == kind, f"got {s} {body}")
        check(f"overview: {name} carries no Retry-After", "retry-after" not in h)
        return body

    # -- The tree --------------------------------------------------------
    s, h, b, first_ms = api.get(f"/api/overview?analysis={analysis}")
    tree_body = json.loads(b)
    if s == 409:
        c.saw(tree_body.get("kind"), s)
        check(
            "tree refused as repositoryTooWide with cutLimit (floor over the ceiling)",
            tree_body.get("kind") == "repositoryTooWide"
            and tree_body["cutLimit"]["form"] == "startSet"
            and tree_body["cutLimit"]["maxElements"] == LIMITS["startSetCeiling"]
            and tree_body["cutLimit"]["requestedElements"] > LIMITS["startSetCeiling"],
            json.dumps(tree_body),
        )
        s2, _, b2, _ = api.get(f"/api/overview?analysis={analysis}")
        check("a tree refusal is cached: the same bytes again", (s2, b2) == (s, b))
        start = refused(
            "the start set of a too-wide repository",
            f"/api/overview/cut?analysis={analysis}&expanded=&tests=include",
            409,
            "repositoryTooWide",
        )
        check("its cutLimit equals the tree's", start.get("cutLimit") == tree_body["cutLimit"])
        c.info("tree refusal", json.dumps(tree_body))
        return
    check("tree served", s == 200, f"{s} {b[:200]!r}")
    tree = tree_body
    sizes["tree"] = (len(b), first_ms)
    _, _, b2, cached_ms = timed(f"/api/overview?analysis={analysis}")
    check("the default tree is cached: byte-identical on every request", b2 == b)
    sizes["tree (cached)"] = (len(b2), cached_ms)
    explicit = f"/api/overview?analysis={analysis}&budget=30&childThreshold=12"
    check("explicit default N and K are the default tree", api.get(explicit)[2] == b)
    check("schema is cartograph.overview/1", tree["schema"] == "cartograph.overview/1")
    check("tree belongs to the current analysis", tree["analysis"] == analysis)
    check("limits advertise the approved values", tree["limits"] == LIMITS, json.dumps(tree["limits"]))
    check(
        "initial cut uses the provisional N = 30 and K = 12",
        (tree["initialCut"]["budget"], tree["initialCut"]["childThreshold"]) == (30, 12),
    )
    check("tree is within maxTreeBytes", len(b) <= LIMITS["maxTreeBytes"], f"{len(b)} bytes")

    root = tree["groups"][0]
    rc = root["counts"]
    pairs = {
        "nodes": (len(tree["nodes"]), totals["nodes"]),
        "root parts": (rc["parts"]["total"], totals["nodes"]),
        "files read + failed": (
            tree["coverage"]["filesRead"]["total"] + tree["coverage"]["filesFailed"]["total"],
            totals["files"],
        ),
        "files failed": (tree["coverage"]["filesFailed"]["total"], totals["files_failed"]),
        "files with diagnostics": (tree["coverage"]["filesWithDiagnostics"]["total"], totals["files_with_diagnostics"]),
        "diagnostics": (rc["diagnostics"]["total"], totals["diagnostics"]),
        "requests exact": (rc["requests"]["exact"]["total"], totals["exact"]),
        "requests strong": (rc["requests"]["strong"]["total"], totals["strong"]),
        "requests ambiguous": (rc["requests"]["ambiguous"]["total"], totals["ambiguous"]),
        "requests no-match": (rc["requests"]["no-match"]["total"], totals["no_match"]),
        "requests unsupported": (rc["requests"]["unsupported"]["total"], totals["unsupported"]),
        "ORM ambiguous": (tree["repositoryOnly"]["ormAmbiguous"], totals["orm_ambiguous"]),
    }
    for name, (ours, theirs) in pairs.items():
        check(f"tree count {name} equals /api/report", ours == theirs, f"tree {ours}, report {theirs}")
    index_of = {g["id"]: g["index"] for g in tree["groups"]}
    check(
        "groups are indexed by position",
        all(g["index"] == i for i, g in enumerate(tree["groups"])),
    )
    check("every node's group exists", all(n["group"] in index_of for n in tree["nodes"]))

    # Non-default N and K: built per request.
    s, _, b3, _ = api.get(f"/api/overview?analysis={analysis}&budget=1&childThreshold=1")
    check(
        "a non-default N and K is served with them",
        s == 200 and json.loads(b3)["initialCut"]["budget"] == 1,
        str(s),
    )
    # Shape refusals.
    for name, query in [
        ("budget 0", "budget=0"),
        ("budget above maxCutElements", f"budget={LIMITS['maxCutElements'] + 1}"),
        ("childThreshold 0", "childThreshold=0"),
        ("budget not a number", "budget=x"),
        ("repeated analysis", f"analysis={analysis}"),
        ("unknown parameter", "tests=include"),
    ]:
        refused(f"tree {name}", f"/api/overview?analysis={analysis}&{query}", 400, "bad-request")
    refused("tree without analysis", "/api/overview", 400, "bad-request")
    if analysis > 1:
        refused("tree of an earlier analysis", f"/api/overview?analysis={analysis - 1}", 409, "staleSelection")

    # -- The initial cut and the start set -----------------------------------
    initial = tree["initialCut"]["expanded"]
    path = f"/api/overview/cut?analysis={analysis}&expanded={','.join(map(str, initial))}&tests=exclude"
    s, _, b, ms = timed(path)
    cut = json.loads(b)
    if s == 409:
        c.saw(cut.get("kind"), s)
        check(
            "an initial cut refused as repositoryTooDense carries relationshipsAtLeast = limit + 1",
            cut.get("kind") == "repositoryTooDense"
            and cut["relationshipLimit"]
            == {
                "relationshipsAtLeast": LIMITS["maxCutRelationships"] + 1,
                "maxRelationships": LIMITS["maxCutRelationships"],
                "form": "startSet",
            },
            json.dumps(cut),
        )
    else:
        check("the initial cut is servable", s == 200, f"{s} {b[:200]!r}")
        check(
            "the initial cut shows initialCut.elements elements",
            len(cut["elements"]) == tree["initialCut"]["elements"],
            f"{len(cut['elements'])} / {tree['initialCut']['elements']}",
        )
        sizes["initial cut (exclude)"] = (len(b), ms)

    forms = ["expanded=", "expanded=0", "expanded=0,0", "expanded=0%2C0"]
    bodies = {}
    for tests in ["include", "exclude"]:
        replies = [api.get(f"/api/overview/cut?analysis={analysis}&{f}&tests={tests}") for f in forms]
        bodies[tests] = replies[0]
        check(
            f"the start set has one form ({tests}): {', '.join(forms)} give identical bytes",
            len({(r[0], r[2]) for r in replies}) == 1,
            str([r[0] for r in replies]),
        )
    s, _, b, _ = bodies["include"]
    dense = s == 409
    cuts = {}
    if dense:
        start = json.loads(b)
        c.saw(start["kind"], s)
        check(
            "a dense start set is 409 repositoryTooDense with relationshipLimit",
            start["kind"] == "repositoryTooDense"
            and start["relationshipLimit"]
            == {
                "relationshipsAtLeast": LIMITS["maxCutRelationships"] + 1,
                "maxRelationships": LIMITS["maxCutRelationships"],
                "form": "startSet",
            },
            json.dumps(start),
        )
        again = api.get(f"/api/overview/cut?analysis={analysis}&expanded=&tests=exclude")
        check("the refusal is recorded: the same under either filter", again[2] == b, again[2][:200])
        check("the tree is still served", api.get(f"/api/overview?analysis={analysis}")[0] == 200)
        # Any other cut over the guard is cutTooDense.
        tops = [g for g in tree["groups"] if g["parent"] == "/" and g["counts"]["childGroups"] > 0]
        if tops:
            body = refused(
                "a non-start cut over the relationship guard",
                f"/api/overview/cut?analysis={analysis}&expanded={tops[0]['index']}&tests=include",
                400,
                "cutTooDense",
            )
            check(
                "cutTooDense carries relationshipsAtLeast = limit + 1 and form expanded",
                body.get("relationshipLimit")
                == {
                    "relationshipsAtLeast": LIMITS["maxCutRelationships"] + 1,
                    "maxRelationships": LIMITS["maxCutRelationships"],
                    "form": "expanded",
                },
                json.dumps(body),
            )
    else:
        for tests in ["include", "exclude"]:
            s, _, b, ms = timed(f"/api/overview/cut?analysis={analysis}&expanded=&tests={tests}")
            cuts[tests] = json.loads(b)
            sizes[f"start-set cut ({tests})"] = (len(b), ms)
            check(f"start-set cut ({tests}) served", s == 200)
            check(f"start-set cut ({tests}) echoes expanded []", cuts[tests]["expanded"] == [])
            bad = conservation(cuts[tests])
            check(f"start-set cut ({tests}) conserves every relationship per kind", not bad, "; ".join(bad[:3]))
            check(
                f"start-set cut ({tests}) accounts for every edge of /api/report",
                sum(k["total"] for k in cuts[tests]["summary"]["perKind"]) == totals["edges"],
            )

    # -- Cuts: every top-level group expanded in turn --------------------------
    tops = [g["index"] for g in tree["groups"] if g["parent"] == "/"]
    largest = (0, 0.0, None)
    served = 0
    for top in tops[:60]:
        s, _, b, ms = api.get(f"/api/overview/cut?analysis={analysis}&expanded={top}&tests=include")
        if s == 200:
            served += 1
            bad = conservation(json.loads(b))
            if bad:
                check(f"cut expanded={top} conserves every relationship per kind", False, "; ".join(bad[:3]))
            if len(b) > largest[0]:
                largest = (len(b), ms, top)
        else:
            c.saw(json.loads(b).get("kind"), s)
    if tops:
        check(
            f"single top-level expansions are served and conserve ({served} of {min(len(tops), 60)})",
            dense or served == min(len(tops), 60),
        )
    if largest[2] is not None:
        sizes[f"largest single expansion (expanded={largest[2]})"] = (largest[0], largest[1])

    # expandAll: served, or refused by the element cap with cutLimit.
    s, _, b, ms = api.get(f"/api/overview/cut?analysis={analysis}&expandAll=true&tests=include")
    body = json.loads(b)
    if s == 200:
        check("expandAll shows every symbol", len(body["elements"]) == totals["nodes"])
        check("expandAll lists every group as expanded", body["expandAll"] is True)
        bad = conservation(body)
        check("expandAll conserves every relationship per kind", not bad, "; ".join(bad[:3]))
        sizes["expandAll (include)"] = (len(b), ms)
    else:
        c.saw(body.get("kind"), s)
        if body.get("kind") == "cutTooLarge":
            check(
                "expandAll over the cap is 400 cutTooLarge with cutLimit",
                s == 400
                and body["cutLimit"]
                == {
                    "requestedElements": totals["nodes"],
                    "maxElements": LIMITS["maxCutElements"],
                    "form": "expandAll",
                },
                json.dumps(body),
            )
            c.info("expandAll refusal", json.dumps(body))
        else:
            check(
                "expandAll is served, or refused by a typed limit",
                body.get("kind") in ("cutTooDense", "repositoryTooDense"),
                f"{s} {body}",
            )

    # -- Cut refusals ------------------------------------------------------------
    refused(
        "cut with an unknown group",
        f"/api/overview/cut?analysis={analysis}&expanded=99999999&tests=include",
        404,
        "unknownGroup",
    )
    nested = [g for g in tree["groups"] if g["parent"] not in (None, "/")]
    if nested:
        refused(
            "cut not closed under ancestors",
            f"/api/overview/cut?analysis={analysis}&expanded={nested[0]['index']}&tests=include",
            400,
            "invalidCut",
        )
    if analysis > 1:
        refused(
            "cut of an earlier analysis",
            f"/api/overview/cut?analysis={analysis - 1}&expanded=&tests=include",
            409,
            "staleSelection",
        )
    for name, query in [
        ("neither form", "tests=include"),
        ("both forms", "expanded=&expandAll=true&tests=include"),
        ("expandAll=TRUE", "expandAll=TRUE&tests=include"),
        ("a non-integer index", "expanded=a&tests=include"),
        ("tests missing", "expanded="),
        ("tests=all", "expanded=&tests=all"),
        ("a repeated parameter", "expanded=&expanded=&tests=include"),
        ("an unknown parameter", "expanded=&tests=include&x=1"),
    ]:
        refused(f"cut with {name}", f"/api/overview/cut?analysis={analysis}&{query}", 400, "bad-request")

    # -- Members ----------------------------------------------------------------
    if not dense:
        keys = cuts["include"]["aggregates"][:20]
        exclude_counts = {(a["kind"], json.dumps(a["from"]), json.dumps(a["to"])): a["count"] for a in cuts["exclude"]["aggregates"]}
        hidden_only = cuts["exclude"]["hiddenRelationships"][:5]
        tiled, bad_tiles, page_ms, page_bytes = 0, [], [], 0
        for a in keys:
            rows, offset, total = [], 0, None
            while True:
                s, _, b, ms = api.get(members_path(analysis, a, index_of, "include", offset, LIMITS["maxMembersPage"]))
                page_ms.append(ms)
                page_bytes = max(page_bytes, len(b))
                page = json.loads(b)
                if s != 200:
                    bad_tiles.append(f"{a['id']}: {s} {page}")
                    break
                total = page["total"]
                rows += page["rows"]
                if not page["rows"]:
                    break
                offset += len(page["rows"])
            if total is None:
                continue
            ids = [r["edge"] for r in rows]
            if len(ids) != total or len(set(ids)) != total:
                bad_tiles.append(f"{a['id']}: {len(ids)} rows ({len(set(ids))} distinct), total {total}")
            if total != a["count"] + a["hidden"]:
                bad_tiles.append(f"{a['id']}: include total {total} != count + hidden")
            key = (a["kind"], json.dumps(a["from"]), json.dumps(a["to"]))
            s, _, b, _ = api.get(members_path(analysis, a, index_of, "exclude", 0, 1))
            if s == 200 and json.loads(b)["total"] != exclude_counts.get(key, 0):
                bad_tiles.append(f"{a['id']}: exclude total != exclude count")
            tiled += 1
        for h in hidden_only:
            s, _, b, _ = api.get(members_path(analysis, h, index_of, "include", 0, 1))
            if s != 200 or json.loads(b)["total"] != h["hidden"]:
                bad_tiles.append(f"hidden {h['id']}: include total != hidden")
        check(
            f"members pages tile total exactly once, rule (a) ({tiled} keys, {len(hidden_only)} hidden)",
            not bad_tiles,
            "; ".join(bad_tiles[:3]),
        )
        if page_ms:
            sizes["members page (limit 500)"] = (page_bytes, statistics.median(page_ms))
        if keys:
            a = keys[0]
            s, _, b, _ = api.get(members_path(analysis, a, index_of, "include", 0, 1))
            total = json.loads(b)["total"]
            s, _, b, _ = api.get(members_path(analysis, a, index_of, "include", total, 1))
            check("offset == total is an empty last page", s == 200 and json.loads(b)["rows"] == [])
            for name, offset, limit in [
                ("limit 0", 0, 0),
                ("limit above 500", 0, 501),
                ("offset beyond total", total + 1, 1),
            ]:
                refused(
                    f"members with {name}",
                    members_path(analysis, a, index_of, "include", offset, limit),
                    400,
                    "invalidMembersQuery",
                )
            # R-4's precedence: with two faults, the earlier check wins.
            overlap = dict(a, to=a["from"])
            refused(
                "members with overlapping ends and limit 0 (overlap first)",
                members_path(analysis, overlap, index_of, "include", 0, 0),
                400,
                "invalidMembersQuery",
            )
            refused(
                "members with an unknown group and limit 0 (the group first)",
                f"/api/overview/members?analysis={analysis}&kind={a['kind']}&from=g99999999&to=g0&tests=include&offset=0&limit=0",
                404,
                "unknownGroup",
            )
            refused(
                "members with an unknown node",
                f"/api/overview/members?analysis={analysis}&kind={a['kind']}&from=n999999999&to=g0&tests=include&offset=0&limit=1",
                404,
                "unknownNode",
            )
            if analysis > 1:
                refused(
                    "members of an earlier analysis with an unknown group (stale first)",
                    f"/api/overview/members?analysis={analysis - 1}&kind={a['kind']}&from=g99999999&to=g0&tests=include&offset=0&limit=1",
                    409,
                    "staleSelection",
                )
    for name, query in [
        ("an unknown kind", "kind=calls&from=g0&to=g1&tests=include&offset=0&limit=1"),
        ("a bad endpoint", "kind=http-call&from=x1&to=g1&tests=include&offset=0&limit=1"),
        ("offset missing", "kind=http-call&from=g0&to=g1&tests=include&limit=1"),
        ("a negative offset", "kind=http-call&from=g0&to=g1&tests=include&offset=-1&limit=1"),
    ]:
        refused(f"members with {name}", f"/api/overview/members?analysis={analysis}&{query}", 400, "bad-request")

    # -- The request target and the head ------------------------------------------
    at = cut_of_length(analysis, LIMITS["maxRequestTarget"])
    s, _, b, _ = api.get(at)
    expected = 409 if dense else 200
    check(
        f"a target of exactly {LIMITS['maxRequestTarget']} bytes is parsed (the start set: {expected})",
        s == expected,
        f"{s}",
    )
    over = cut_of_length(analysis, LIMITS["maxRequestTarget"] + 1)
    body = refused("a target one byte over", over, 400, "selection-too-long")
    groups = len(over.split("expanded=")[1].split(","))
    check(
        "selection-too-long carries targetLimit with expandedGroups",
        body.get("targetLimit")
        == {
            "targetBytes": LIMITS["maxRequestTarget"] + 1,
            "maxTargetBytes": LIMITS["maxRequestTarget"],
            "expandedGroups": groups,
        },
        json.dumps(body.get("targetLimit")),
    )
    pad = "0" * LIMITS["maxRequestTarget"]
    for name, path in [
        ("tree", f"/api/overview?analysis={analysis}&budget={pad}"),
        (
            "members",
            f"/api/overview/members?analysis={analysis}&kind=http-call&from=g{pad}&to=g1&tests=include&offset=0&limit=1",
        ),
        ("malformed cut", f"/api/overview/cut?analysis=x&analysis=y&bogus={pad}"),
    ]:
        body = refused(f"an over-long {name} target, before parsing", path, 400, "selection-too-long")
        check(f"the {name} refusal has no expandedGroups", "expandedGroups" not in body.get("targetLimit", {}))
    s, _, _, _ = api.get(f"/api/status?pad={'a' * LIMITS['maxRequestTarget']}")
    check("an existing route ignores the target limit", s == 200, str(s))
    head = f"GET /api/overview/cut?analysis={analysis}&tests=include&expanded=0".encode()
    while len(head) <= MAX_HEAD:
        head += b",0"
    s, b = api.send_bytes(head[: MAX_HEAD + 1])
    c.saw("bad-request", s)
    check(
        "a head over 16 KiB gets the reader's existing refusal",
        s == 400 and json.loads(b) == {"kind": "bad-request", "message": "request head too large"},
        f"{s} {b[:120]!r}",
    )
    check("the next request is served normally", api.get("/api/status")[0] == 200)

    # -- Security and methods on the three routes -----------------------------------
    for path in ["/api/overview", "/api/overview/cut", "/api/overview/members"]:
        target = f"{path}?analysis={analysis}"
        for name, headers, token, expected in [
            ("no token", {}, False, 401),
            ("a foreign Host", {"Host": f"evil.example:{api.port}"}, True, 421),
            ("a foreign Origin", {"Origin": "http://evil.example"}, True, 403),
        ]:
            s, _, _, _ = api.raw("GET", target, headers, token)
            check(f"{path} with {name} -> {expected}", s == expected, str(s))
        for method in ["POST", "PUT", "DELETE"]:
            s, _, b, _ = api.raw(method, target)
            check(f"{method} {path} -> 405 method", s == 405 and json.loads(b)["kind"] == "method", str(s))

    # -- Existing routes are unchanged ---------------------------------------------
    s, h, b, _ = api.get("/api/report")
    expected_headers = {
        "content-type": "application/json; charset=utf-8",
        "connection": "close",
        "cache-control": "no-store",
        "x-content-type-options": "nosniff",
        "referrer-policy": "no-referrer",
        "cross-origin-resource-policy": "same-origin",
        "x-frame-options": "DENY",
    }
    check(
        "an existing route keeps its headers, and no Retry-After",
        s == 200 and all(h.get(k) == v for k, v in expected_headers.items()) and "retry-after" not in h,
    )
    check(
        "the existing parser still takes the last of a repeated parameter",
        api.get("/api/analysis?x=1&x=2&unknown")[0] == 200,
    )

    c.record["info"]["sizes"] = {k: {"bytes": v[0], "ms": round(v[1], 2)} for k, v in sizes.items()}
    for name, (size, ms) in sizes.items():
        print(f"INFO bytes and latency: {name}: {size:,} bytes, {ms:.1f} ms")


def status_table(c):
    """Every observed error (kind, status) must be the approved one."""
    wrong = {k: sorted(v) for k, v in c.record["statuses"].items() if k in APPROVED and v != {APPROVED[k]}}
    c.check("every observed overview error has its approved status", not wrong, json.dumps(wrong))
    seen = sorted(k for k in c.record["statuses"] if k in APPROVED)
    c.info("approved kinds observed in this run", ", ".join(f"{k} {APPROVED[k]}" for k in seen))
    c.info(
        "approved kinds not observable in this run",
        ", ".join(k for k in APPROVED if k not in c.record["statuses"]) or "none",
    )


# ---------------------------------------------------------------------------
# Tests 50 and 60.


def realistic_load(api, c):
    """Test 50 and test 60 (first half): realistic use is never refused."""
    _, st = api.request("GET", "/api/status")
    analysis = st["analysis"]
    _, _, b, _ = api.get(f"/api/overview?analysis={analysis}")
    tree = json.loads(b)
    index_of = {g["id"]: g["index"] for g in tree["groups"]}
    cuts = [f"/api/overview/cut?analysis={analysis}&expanded=&tests=include"]
    for top in [g for g in tree["groups"] if g["parent"] == "/"]:
        cuts.append(f"/api/overview/cut?analysis={analysis}&expanded={top['index']}&tests=include")
        for child in [g for g in tree["groups"] if g["parent"] == top["id"]]:
            cuts.append(f"/api/overview/cut?analysis={analysis}&expanded={top['index']},{child['index']}&tests=exclude")
    rng = random.Random(50)
    plans = [[rng.choice(cuts) for _ in range(40)] for _ in range(3)]
    codes, times, lock = {}, [], threading.Lock()

    def client(plan):
        for path in plan:
            s, _, _, ms = api.get(path)
            with lock:
                codes[s] = codes.get(s, 0) + 1
                times.append(ms)

    started = time.perf_counter()
    threads = [threading.Thread(target=client, args=(p,)) for p in plans]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    wall = (time.perf_counter() - started) * 1000
    c.check(
        "test 50: 3 clients x 40 valid cuts get no 503",
        503 not in codes and sum(codes.values()) == 120,
        json.dumps(codes),
    )
    c.check("test 50: every cut is served", codes.get(200, 0) == 120, json.dumps(codes))
    c.info("test 50 statuses", json.dumps(codes))
    c.info("test 50 latency", f"{summary_ms(times)}; wall {wall:.0f} ms; {len(cuts)} distinct cuts, seed 50")

    # Test 60, first half: every start-set key paged, 3 clients at once.
    _, _, b, _ = api.get(f"/api/overview/cut?analysis={analysis}&expanded=&tests=include")
    keys = json.loads(b)["aggregates"]
    codes60, times60 = {}, []

    def pager():
        for a in keys:
            offset = 0
            while True:
                s, _, b, ms = api.get(members_path(analysis, a, index_of, "include", offset, LIMITS["maxMembersPage"]))
                with lock:
                    codes60[s] = codes60.get(s, 0) + 1
                    times60.append(ms)
                if s != 200:
                    break
                rows = json.loads(b)["rows"]
                if not rows:
                    break
                offset += len(rows)

    threads = [threading.Thread(target=pager) for _ in range(3)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    c.check(
        f"test 60: 3 clients paging all {len(keys)} start-set keys get no 503",
        set(codes60) == {200},
        json.dumps(codes60),
    )
    c.info("test 60 (realistic) statuses", json.dumps(codes60))
    c.info("test 60 (realistic) latency", summary_ms(times60))


def thread_count(pid):
    """The operating system's thread count for a process, or None."""
    if pid is None:
        return None
    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        # A process snapshot: each entry carries its process's thread count,
        # and it is far cheaper than enumerating every thread on the system.
        class ProcessEntry32(ctypes.Structure):
            _fields_ = [
                ("dwSize", wintypes.DWORD),
                ("cntUsage", wintypes.DWORD),
                ("th32ProcessID", wintypes.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t),
                ("th32ModuleID", wintypes.DWORD),
                ("cntThreads", wintypes.DWORD),
                ("th32ParentProcessID", wintypes.DWORD),
                ("pcPriClassBase", wintypes.LONG),
                ("dwFlags", wintypes.DWORD),
                ("szExeFile", ctypes.c_wchar * 260),
            ]

        kernel32 = ctypes.windll.kernel32
        kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
        snapshot = kernel32.CreateToolhelp32Snapshot(0x00000002, 0)  # TH32CS_SNAPPROCESS
        if snapshot is None or snapshot == ctypes.c_void_p(-1).value:
            return None
        entry = ProcessEntry32()
        entry.dwSize = ctypes.sizeof(entry)
        count = None
        ok = kernel32.Process32FirstW(snapshot, ctypes.byref(entry))
        while ok:
            if entry.th32ProcessID == pid:
                count = entry.cntThreads
                break
            ok = kernel32.Process32NextW(snapshot, ctypes.byref(entry))
        kernel32.CloseHandle(snapshot)
        return count
    try:
        with open(f"/proc/{pid}/status", encoding="ascii") as status:
            for line in status:
                if line.startswith("Threads:"):
                    return int(line.split()[1])
    except OSError:
        return None
    return None


def members_burst(api, c, pid=None, burst=32):
    """Test 60 (second half): a burst of members requests on the largest key."""
    _, st = api.request("GET", "/api/status")
    analysis = st["analysis"]
    _, _, b, _ = api.get(f"/api/overview?analysis={analysis}")
    tree = json.loads(b)
    index_of = {g["id"]: g["index"] for g in tree["groups"]}
    _, _, b, _ = api.get(f"/api/overview/cut?analysis={analysis}&expanded=&tests=include")
    key = max(json.loads(b)["aggregates"], key=lambda a: a["count"])
    total = key["count"]
    c.info("test 60 burst key members", f"{total:,}")
    rng = random.Random(60)
    plans = [(rng.randrange(0, total), rng.choice([1, 100, 500])) for _ in range(burst)]
    results, lock = [], threading.Lock()
    barrier = threading.Barrier(burst)
    state = {"sampling": True, "peak": 0, "samples": 0}

    def sample():
        while state["sampling"]:
            n = thread_count(pid)
            if n is not None:
                state["samples"] += 1
                state["peak"] = max(state["peak"], n)
            time.sleep(0.002)

    def one(offset, limit):
        barrier.wait()
        s, h, b, ms = api.get(members_path(analysis, key, index_of, "include", offset, limit))
        with lock:
            results.append((s, h, b, ms, offset, limit, time.perf_counter()))

    baseline = thread_count(pid)
    sampler = threading.Thread(target=sample) if baseline is not None else None
    if sampler:
        sampler.start()
    threads = [threading.Thread(target=one, args=p) for p in plans]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    last_reply = max(r[6] for r in results)
    settled_ms = None
    if sampler:
        deadline = time.perf_counter() + 5
        while time.perf_counter() < deadline:
            if thread_count(pid) <= baseline:
                settled_ms = (time.perf_counter() - last_reply) * 1000
                break
            time.sleep(0.002)
        state["sampling"] = False
        sampler.join()

    reasons, bad, ok_ms, busy_ms = {}, [], [], []
    for s, h, b, ms, offset, limit, _ in results:
        body = json.loads(b)
        if s == 200:
            ok_ms.append(ms)
            if len(body["rows"]) != min(limit, total - offset) or body["total"] != total:
                bad.append(f"200 with {len(body['rows'])} rows for offset {offset} limit {limit}")
        elif s == 503:
            busy_ms.append(ms)
            c.saw("busy", s)
            reason = body.get("reason")
            reasons[reason] = reasons.get(reason, 0) + 1
            if body.get("kind") != "busy" or h.get("retry-after") != "1" or reason not in ("queue-full", "wait-expired"):
                bad.append(f"503 {body} retry-after {h.get('retry-after')}")
        else:
            bad.append(f"{s} {body}")
    served = sum(1 for r in results if r[0] == 200)
    c.check(
        f"test 60: a burst of {burst} members requests gets only 200 or 503 busy, with complete bodies",
        not bad and len(results) == burst,
        "; ".join(bad[:3]),
    )
    c.info("test 60 burst outcomes", json.dumps({"200": served, **{f"503 {k}": v for k, v in reasons.items()}}))
    c.info("test 60 burst latency, served", summary_ms(ok_ms))
    c.info("test 60 burst latency, refused", summary_ms(busy_ms))
    if baseline is not None:
        peak = state["peak"]
        c.info(
            "test 60 server threads (operating system)",
            f"baseline {baseline}, peak {peak} (+{peak - baseline}) over {state['samples']} samples; "
            + (f"back to baseline {settled_ms:.0f} ms after the last reply" if settled_ms is not None else "not back within 5 s"),
        )
        c.check(
            f"test 60: the server's threads rise by at most the {burst} connection threads",
            peak - baseline <= burst,
            f"+{peak - baseline}",
        )
        c.check("test 60: every connection thread has ended after the burst", settled_ms is not None)
    else:
        print("SKIP thread sampling (the server was not started by this script)")


# ---------------------------------------------------------------------------
# Synthetic repositories (deterministic: the same bytes on every run).


def synth(root):
    def write(rel, text):
        path = os.path.join(root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)

    def service(repo, s):
        write(
            f"{repo}/svc{s:04}/app.py",
            f"from fastapi import APIRouter\n\nrouter = APIRouter()\n\n\n@router.get('/api/s{s}/e0/')\ndef s{s}_e0():\n    return 0\n",
        )

    def client(repo, rel, functions):
        text = ""
        for k, calls in enumerate(functions):
            text += f"export function call{k}() {{\n"
            text += "".join(f"  fetch('/api/s{s}/e0/');\n" for s in calls)
            text += "  return 1;\n}\n"
        write(f"{repo}/{rel}", text)

    for repo in ["members", "wide", "dense"]:
        write(f"{repo}/pyproject.toml", f"[project]\nname = 'r6-{repo}'\n")
    # members: one key of 100,000 members (200 functions x 500 fetches of one
    # route), as desktop test 55 builds it.
    service("members", 0)
    client("members", "web0000/c.ts", [[0] * 500 for _ in range(200)])
    # wide: 5,001 top-level folders, each a route and a client calling it, so
    # the start set's floor is 5,001 > START_SET_CEILING.
    for p in range(5001):
        service("wide", p)
        client("wide", f"svc{p:04}/c.ts", [[p]])
    # dense: 101 client folders, each fetching one route of each of 100
    # services: 10,100 start-set keys > MAX_CUT_RELATIONSHIPS.
    for s in range(100):
        service("dense", s)
    for k in range(101):
        client("dense", f"web{k:04}/c.ts", [list(range(100))])
    print(f"wrote {root}/members, {root}/wide and {root}/dense")


# ---------------------------------------------------------------------------
# Running.


def run(api, cli, load, burst, pid, record):
    c = Checks()
    if cli is not None:
        existing_checks(api, cli, c)
    else:
        print("SKIP sections 1-7 (no CLI JSON given)")
    overview_checks(api, c)
    if load:
        realistic_load(api, c)
    if burst:
        members_burst(api, c, pid)
    status_table(c)
    if record:
        c.record["statuses"] = {k: sorted(v) for k, v in c.record["statuses"].items()}
        with open(record, "w", encoding="utf-8") as f:
            json.dump(c.record, f, indent=1)
    print(f"RESULT {'PASS' if c.failures == 0 else 'FAIL'}: {c.failures} failure(s) of {c.record['checks']} checks")
    return 1 if c.failures else 0


def serve(argv):
    exe, repo = argv[0], argv[1]
    opts = argv[2:]

    def opt(name):
        return opts[opts.index(name) + 1] if name in opts else None

    cli_path, record = opt("--cli"), opt("--record")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    assets = tempfile.mkdtemp(prefix="cartograph-verify-assets-")
    proc = subprocess.Popen(
        [exe, "--port", str(port), "--assets", assets, repo],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    try:
        token = None
        for _ in range(10):
            m = re.search(r"#token=([0-9a-f]+)", proc.stdout.readline())
            if m:
                token = m.group(1)
                break
        if token is None:
            print("FAIL the server printed no session URL")
            return 1
        api = Api(f"http://127.0.0.1:{port}", token)

        def wait_for(analysis=None):
            started = time.perf_counter()
            while True:
                _, st = api.request("GET", "/api/status")
                if st["phase"] == "failed":
                    raise SystemExit(f"FAIL the analysis failed: {st['error']}")
                if st["phase"] == "ready" and (analysis is None or st["analysis"] == analysis):
                    return (time.perf_counter() - started) * 1000
                time.sleep(0.1)

        first = wait_for()
        _, started = api.request("POST", "/api/analyze")
        second = wait_for(started["started"])
        print(f"INFO analyses: first ready after {first:.0f} ms, reanalysis {second:.0f} ms (analysis {started['started']})")
        cli = None
        if cli_path:
            with open(cli_path, encoding="utf-8") as f:
                cli = json.load(f)
        return run(api, cli, "--load" in opts, "--burst" in opts, proc.pid, record)
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        os.rmdir(assets)


def main() -> int:
    if len(sys.argv) >= 3 and sys.argv[1] == "synth":
        synth(sys.argv[2])
        return 0
    if len(sys.argv) >= 4 and sys.argv[1] == "serve":
        return serve(sys.argv[2:])
    base, token, cli_path = sys.argv[1], sys.argv[2], sys.argv[3]
    with open(cli_path, encoding="utf-8") as f:
        cli = json.load(f)
    return run(Api(base, token), cli, "--load" in sys.argv, "--burst" in sys.argv, None, None)


if __name__ == "__main__":
    sys.exit(main())
