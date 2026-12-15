#!/usr/bin/env python3
"""Tests for compare_edges.py. Standard library `unittest`; run directly."""

from __future__ import annotations

import copy
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import compare_edges as C  # noqa: E402


def edge(i, kind, file, line, confidence=0.98, provenance="route-matcher"):
    return {"id": i, "kind": kind, "file": file, "line": line,
            "confidence": confidence, "provenance": provenance,
            "source": 0, "target": 1, "evidence": []}


def call(file, line, route, status="no-match"):
    return {"client_file": file, "client_line": line, "client_route": route,
            "status": status, "candidates": []}


def run_document():
    return {
        "root": "posthog",
        "elapsed_ms": 1000,
        "graph": {"nodes": [
            {"id": 0, "kind": "function", "name": "listHooks", "file": "frontend/src/lib/api.ts"},
            {"id": 1, "kind": "function", "name": "health", "file": "services/stripe-mock/main.py"},
            {"id": 2, "kind": "function", "name": "list_actions", "file": "posthog/api/action.py"},
            {"id": 3, "kind": "class", "name": "Action", "file": "posthog/models/action.py"},
        ], "edges": [
            edge(0, "http-call", "nodejs/src/common/api/router.ts", 43),
            edge(1, "http-call", "frontend/src/lib/api.ts", 12, confidence=0.78400004),
            edge(2, "orm-access", "posthog/api/action.py", 7, provenance="orm-resolution"),
        ]},
        "matches": [
            call("nodejs/src/cdp/cdp-api.ts", 101, "GET /public/hooks"),
            call("nodejs/src/common/api/router.ts", 43, "GET /_health", "exact"),
            call("frontend/src/lib/api.ts", 12, "GET /api/projects"),
        ],
    }


class Compare(unittest.TestCase):
    def test_identical_runs_agree(self):
        report = C.compare(run_document(), run_document())
        self.assertTrue(report["identical"])
        self.assertIsNone(report["edges"]["first_divergence"])

    def test_timing_is_not_compared(self):
        other = run_document()
        other["elapsed_ms"] = 999_999
        self.assertTrue(C.compare(run_document(), other)["identical"])

    def test_a_missing_client_call_is_the_first_divergence(self):
        # The shape of the PostHog question: a route registration read as a
        # request on one side and not on the other.
        after = run_document()
        after["matches"] = [m for m in after["matches"]
                            if m["client_file"] != "nodejs/src/cdp/cdp-api.ts"]
        report = C.compare(run_document(), after)

        self.assertFalse(report["identical"])
        calls = report["client_calls"]
        self.assertEqual(calls["only_left"],
                         [["nodejs/src/cdp/cdp-api.ts", 101, "GET /public/hooks", "no-match"]])
        self.assertEqual(calls["only_right"], [])
        self.assertEqual(calls["first_divergence"]["side"], "left")
        self.assertEqual(calls["per_file"],
                         [{"file": "nodejs/src/cdp/cdp-api.ts", "only_left": 1, "only_right": 0}])

    def test_divergences_are_reported_in_path_order(self):
        after = run_document()
        after["matches"] = [after["matches"][1]]  # drop cdp-api.ts and frontend api.ts
        first = C.compare(run_document(), after)["client_calls"]["first_divergence"]
        self.assertEqual(first["item"][0], "frontend/src/lib/api.ts")

    def test_a_changed_confidence_is_a_difference(self):
        after = run_document()
        after["graph"]["edges"][0]["confidence"] = 0.9
        report = C.compare(run_document(), after)
        self.assertFalse(report["identical"])
        self.assertEqual(len(report["edges"]["only_left"]), 1)
        self.assertEqual(len(report["edges"]["only_right"]), 1)

    def test_renumbering_is_not_a_divergence_but_is_not_identical(self):
        # Ids are graph-local: dropping one edge renumbers those after it.
        # That must not swamp the one real difference.
        after = run_document()
        after["graph"]["edges"].pop(0)
        for i, e in enumerate(after["graph"]["edges"]):
            e["id"] = i
        report = C.compare(run_document(), after)
        self.assertEqual(len(report["edges"]["only_left"]), 1)
        self.assertEqual(report["edges"]["only_right"], [])
        self.assertFalse(report["identical"])

    def test_same_edges_numbered_differently_are_not_identical(self):
        after = run_document()
        edges = after["graph"]["edges"]
        edges[0]["id"], edges[1]["id"] = edges[1]["id"], edges[0]["id"]
        report = C.compare(run_document(), after)
        self.assertEqual(report["edges"]["only_left"], [])
        self.assertFalse(report["edge_numbering_identical"])
        self.assertFalse(report["identical"])

    def test_a_changed_provenance_is_a_difference(self):
        after = run_document()
        after["graph"]["edges"][2]["provenance"] = "static-import-resolution"
        self.assertFalse(C.compare(run_document(), after)["identical"])

    def test_renumbering_does_not_mask_a_content_change_elsewhere(self):
        # One edge dropped, the rest renumbered, and a surviving edge's
        # confidence changed: both real differences must still be reported.
        after = run_document()
        after["graph"]["edges"].pop(0)
        for i, e in enumerate(after["graph"]["edges"]):
            e["id"] = i
        after["graph"]["edges"][-1]["confidence"] = 0.5
        edges = C.compare(run_document(), after)["edges"]
        self.assertEqual(
            sorted(item[1] for item in edges["only_left"]),
            ["nodejs/src/common/api/router.ts:43", "posthog/api/action.py:7"],
        )
        self.assertEqual([item[1] for item in edges["only_right"]], ["posthog/api/action.py:7"])
        self.assertEqual(edges["only_right"][0][2], 0.5)

    def test_an_edge_to_a_different_target_is_a_difference(self):
        # Same call site, kind, confidence and provenance, but the request now
        # reaches another handler. Without endpoints in the key this compared
        # as identical.
        after = run_document()
        after["graph"]["edges"][0]["target"] = 2
        report = C.compare(run_document(), after)
        self.assertFalse(report["identical"])
        self.assertEqual(report["edges"]["only_left"][0][5][1], "health")
        self.assertEqual(report["edges"]["only_right"][0][5][1], "list_actions")

    def test_an_edge_from_a_different_source_is_a_difference(self):
        after = run_document()
        self.assertEqual(after["graph"]["edges"][2]["source"], 0)
        after["graph"]["edges"][2]["source"] = 3
        self.assertFalse(C.compare(run_document(), after)["identical"])

    def test_node_ids_are_not_part_of_an_endpoint(self):
        # Endpoints are compared by (kind, name, file); renumbering the nodes
        # alone changes nothing.
        after = run_document()
        remap = {0: 3, 1: 2, 2: 1, 3: 0}
        for node in after["graph"]["nodes"]:
            node["id"] = remap[node["id"]]
        for edge in after["graph"]["edges"]:
            edge["source"], edge["target"] = remap[edge["source"]], remap[edge["target"]]
        self.assertTrue(C.compare(run_document(), after)["identical"])

    def test_a_call_matched_on_one_side_and_refused_on_the_other_is_a_difference(self):
        # Same call site and route, a different decision. Without the status
        # in the key this compared as identical.
        after = run_document()
        after["matches"][1]["status"] = "ambiguous"
        calls = C.compare(run_document(), after)["client_calls"]
        self.assertEqual(calls["only_left"][0][3], "exact")
        self.assertEqual(calls["only_right"][0][3], "ambiguous")

    def test_two_runs_are_compared_without_rounding(self):
        # The six-decimal rounding is the M08 labeller's, and is applied only
        # against the M08 dataset. Between two engine runs 0.78400004 and
        # 0.784 are different confidences.
        after = run_document()
        after["graph"]["edges"][1]["confidence"] = 0.784
        report = C.compare(run_document(), after)
        self.assertFalse(report["identical"])
        self.assertEqual(report["edges"]["only_left"][0][2], 0.78400004)


class AgainstM08(unittest.TestCase):
    def dataset(self, document):
        records = [{"repository": "posthog", "kind": e["kind"], "at": f"{e['file']}:{e['line']}",
                    "edge": e["id"], "confidence": round(e["confidence"], 6),
                    "provenance": e["provenance"]}
                   for e in document["graph"]["edges"]]
        records.append({"repository": "zulip", "kind": "call", "at": "x.py:1", "edge": 0,
                        "confidence": 0.9, "provenance": "static-import-resolution"})
        return {"records": records}

    def test_the_labellers_rounding_is_not_a_difference(self):
        document = run_document()
        report = C.compare(document, dataset=self.dataset(document), repository="posthog")
        self.assertTrue(report["identical"], report)

    def test_without_that_rounding_it_would_be_one(self):
        # The guard against normalising too much: compared exactly, 0.78400004
        # and 0.784 differ, and they should.
        document = run_document()
        dataset = self.dataset(document)
        exact = C.edges_of_match(document)
        self.assertNotEqual(exact, C.edges_of_m08(dataset, "posthog"))

    def test_a_missing_edge_is_found(self):
        document = run_document()
        dataset = self.dataset(document)
        shorter = copy.deepcopy(document)
        shorter["graph"]["edges"].pop(0)
        report = C.compare(shorter, dataset=dataset, repository="posthog")
        self.assertFalse(report["identical"])
        self.assertEqual(report["edges"]["only_right"][0][1], "nodejs/src/common/api/router.ts:43")

    def test_a_renumbered_edge_against_the_dataset_is_not_identical(self):
        document = run_document()
        dataset = self.dataset(document)
        dataset["records"][0]["edge"] = 99
        report = C.compare(document, dataset=dataset, repository="posthog")
        self.assertEqual(report["edges"]["only_left"], [])
        self.assertFalse(report["edge_numbering_identical"])
        self.assertFalse(report["identical"])


class CommandLine(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="cartograph compare ")
        self.addCleanup(lambda: __import__("shutil").rmtree(self.tmp, ignore_errors=True))

    def write(self, name, document):
        path = os.path.join(self.tmp, name)
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(document, handle)
        return path

    def run_main(self, *argv):
        out = io.StringIO()
        with redirect_stdout(out):
            status = C.main(list(argv))
        return status, out.getvalue()

    def test_identical_documents_exit_0(self):
        a = self.write("a.json", run_document())
        b = self.write("b.json", run_document())
        status, out = self.run_main(a, b)
        self.assertEqual(status, 0)
        self.assertTrue(out.strip().endswith("identical"))

    def test_different_documents_exit_1(self):
        after = run_document()
        after["matches"].pop()
        status, out = self.run_main(self.write("a.json", run_document()),
                                    self.write("b.json", after))
        self.assertEqual(status, 1)
        self.assertIn("DIFFERENT", out)

    def test_an_unknown_repository_is_bad_input(self):
        dataset = self.write("d.json", {"records": []})
        status, _ = self.run_main(self.write("a.json", run_document()),
                                  "--m08", dataset, "--repository", "posthog")
        self.assertEqual(status, 2)



class BadInput(unittest.TestCase):
    """A missing or malformed input exits 2, not 1 ("the runs differ") (#212).

    A caller that trusts the exit status, such as a parity check, would read a
    mistyped path or a truncated document as two runs that disagree.
    """

    setUp = CommandLine.setUp
    write = CommandLine.write

    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            status = C.main(list(argv))
        return status, out.getvalue(), err.getvalue()

    def write_text(self, name, text):
        path = os.path.join(self.tmp, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)
        return path

    def assert_bad(self, argv, path, problem):
        status, out, err = self.run_main(*argv)
        self.assertEqual(status, 2, out + err)
        self.assertEqual(out, "")
        lines = err.strip().splitlines()
        self.assertEqual(len(lines), 1, err)
        self.assertIn(path, lines[0])
        self.assertIn(problem, lines[0])

    def ok(self):
        return self.write("ok.json", run_document())

    def test_a_missing_right_file(self):
        missing = os.path.join(self.tmp, "missing.json")
        self.assert_bad([self.ok(), missing], missing, "cannot read")

    def test_a_missing_left_file(self):
        missing = os.path.join(self.tmp, "missing.json")
        self.assert_bad([missing, self.ok()], missing, "cannot read")

    def test_a_file_that_is_not_json(self):
        bad = self.write_text("bad.json", "not json")
        self.assert_bad([self.ok(), bad], bad, "not JSON")

    def test_a_truncated_document(self):
        text = json.dumps(run_document())
        bad = self.write_text("truncated.json", text[: len(text) // 2])
        self.assert_bad([bad, self.ok()], bad, "not JSON")

    def test_a_document_without_a_graph(self):
        bad = self.write("wrongshape.json", {"summary": {}})
        self.assert_bad([self.ok(), bad], bad, "graph")

    def test_a_document_without_matches(self):
        document = run_document()
        del document["matches"]
        bad = self.write("nomatches.json", document)
        self.assert_bad([bad, self.ok()], bad, "matches")

    def test_a_json_value_that_is_not_an_object(self):
        bad = self.write("list.json", [1, 2])
        self.assert_bad([self.ok(), bad], bad, "graph")

    def test_an_edge_missing_a_field(self):
        document = run_document()
        del document["graph"]["edges"][0]["provenance"]
        bad = self.write("edge.json", document)
        self.assert_bad([self.ok(), bad], bad, "provenance")

    def test_an_edge_naming_no_node(self):
        document = run_document()
        document["graph"]["edges"][0]["target"] = 99
        bad = self.write("dangling.json", document)
        self.assert_bad([self.ok(), bad], bad, "99")

    def test_a_missing_dataset(self):
        missing = os.path.join(self.tmp, "missing-dataset.json")
        self.assert_bad([self.ok(), "--m08", missing, "--repository", "posthog"],
                        missing, "cannot read")

    def test_a_dataset_without_records(self):
        bad = self.write("dataset.json", {"bound_to": {}})
        self.assert_bad([self.ok(), "--m08", bad, "--repository", "posthog"], bad, "records")

    def test_a_malformed_document_against_the_dataset(self):
        dataset = self.write("dataset.json", {"records": [
            {"repository": "posthog", "kind": "call", "at": "x.py:1", "edge": 0,
             "confidence": 0.9, "provenance": "static-import-resolution"}]})
        bad = self.write("wrongshape.json", {"summary": {}})
        self.assert_bad([bad, "--m08", dataset, "--repository", "posthog"], bad, "graph")

    def test_well_formed_inputs_still_compare(self):
        # The refusals must not swallow a real answer.
        after = run_document()
        after["matches"].pop()
        status, out, err = self.run_main(self.ok(), self.write("b.json", after))
        self.assertEqual((status, err), (1, ""))
        self.assertIn("DIFFERENT", out)



class AgainstM08NeedsOnlyEdges(unittest.TestCase):
    """`--m08` compares only the graph's edges, so only they are required."""

    setUp = CommandLine.setUp
    write = CommandLine.write
    run_main = BadInput.run_main

    def dataset(self, document):
        return self.write("dataset.json", {"records": [
            {"repository": "posthog", "kind": e["kind"], "at": f"{e['file']}:{e['line']}",
             "edge": e["id"], "confidence": round(e["confidence"], 6),
             "provenance": e["provenance"]} for e in document["graph"]["edges"]]})

    def test_a_graph_only_document_still_compares(self):
        document = run_document()
        dataset = self.dataset(document)
        graph_only = {"graph": {"edges": document["graph"]["edges"]}}
        status, out, err = self.run_main(self.write("graph-only.json", graph_only),
                                         "--m08", dataset, "--repository", "posthog")
        self.assertEqual((status, err), (0, ""))
        self.assertTrue(out.strip().endswith("identical"))

    def test_an_edge_missing_a_compared_field_is_still_bad_input(self):
        document = run_document()
        dataset = self.dataset(document)
        del document["graph"]["edges"][0]["confidence"]
        bad = self.write("bad.json", {"graph": document["graph"]})
        status, out, err = self.run_main(bad, "--m08", dataset, "--repository", "posthog")
        self.assertEqual((status, out), (2, ""))
        self.assertIn(bad, err)
        self.assertIn("confidence", err)

    def test_a_document_without_a_graph_is_still_bad_input(self):
        dataset = self.dataset(run_document())
        bad = self.write("wrongshape.json", {"matches": []})
        status, _, err = self.run_main(bad, "--m08", dataset, "--repository", "posthog")
        self.assertEqual(status, 2)
        self.assertIn("graph", err)


if __name__ == "__main__":
    unittest.main()
