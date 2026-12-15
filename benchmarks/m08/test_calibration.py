#!/usr/bin/env python3
"""Deterministic tests for the M08 calibration and labelling machinery.

Standard library `unittest`; no dependency is added for testing. Run directly
or through `make gates`, which invokes this file.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import calibrate as C  # noqa: E402
import label_edges as L  # noqa: E402


def rec(conf, label, kind="http-call", prov="route-matcher", at="a.py:1", edge=0):
    return {"confidence": conf, "label": label, "kind": kind,
            "provenance": prov, "at": at, "edge": edge}


class WilsonInterval(unittest.TestCase):
    def test_a_perfect_sample_does_not_claim_certainty(self):
        low, high = C.wilson(10, 10)
        self.assertLess(low, 1.0, "10/10 must not produce a lower bound of 1.0")
        self.assertEqual(high, 1.0)

    def test_a_wider_interval_for_a_smaller_sample(self):
        narrow = C.wilson(900, 1000)
        wide = C.wilson(9, 10)
        self.assertLess(wide[0], narrow[0])

    def test_an_empty_sample_has_no_interval(self):
        self.assertEqual(C.wilson(0, 0), (None, None))


class Summarise(unittest.TestCase):
    def test_unverifiable_records_are_excluded_from_accuracy(self):
        s = C.summarise([rec(0.9, "TRUE_POSITIVE"), rec(0.9, "FALSE_POSITIVE"),
                         rec(0.9, "UNVERIFIABLE")])
        self.assertEqual(s["produced"], 3)
        self.assertEqual(s["verified"], 2)
        self.assertEqual(s["observed_accuracy"], 0.5)
        self.assertEqual(s["unverifiable"], 1)

    def test_a_small_sample_is_flagged(self):
        self.assertFalse(C.summarise([rec(0.9, "TRUE_POSITIVE")])["sample_adequate"])
        many = [rec(0.9, "TRUE_POSITIVE") for _ in range(C.WEAK_SAMPLE)]
        self.assertTrue(C.summarise(many)["sample_adequate"])

    def test_a_group_with_no_verified_records_reports_no_accuracy(self):
        s = C.summarise([rec(0.7, "UNVERIFIABLE") for _ in range(50)])
        self.assertIsNone(s["observed_accuracy"])
        self.assertIsNone(s["ci95"])


class CalibrationError(unittest.TestCase):
    def test_perfect_calibration_is_zero(self):
        # 80 correct of 100 at stated 0.8.
        records = [rec(0.8, "TRUE_POSITIVE") for _ in range(80)]
        records += [rec(0.8, "FALSE_POSITIVE") for _ in range(20)]
        self.assertEqual(C.calibration_error(records)["ece"], 0.0)

    def test_underconfidence_is_measured_not_ignored(self):
        # Always right, but only claims 0.8: a real gap of 0.2.
        records = [rec(0.8, "TRUE_POSITIVE") for _ in range(100)]
        out = C.calibration_error(records)
        self.assertAlmostEqual(out["ece"], 0.2, places=6)
        self.assertAlmostEqual(out["mce"], 0.2, places=6)

    def test_ece_is_weighted_by_population(self):
        # 90 well-calibrated observations and 10 badly calibrated ones.
        records = [rec(0.9, "TRUE_POSITIVE") for _ in range(81)]
        records += [rec(0.9, "FALSE_POSITIVE") for _ in range(9)]   # 0.9 observed
        records += [rec(0.2, "TRUE_POSITIVE") for _ in range(10)]   # 1.0 observed, gap 0.8
        out = C.calibration_error(records)
        self.assertAlmostEqual(out["ece"], 0.08, places=6)
        self.assertAlmostEqual(out["mce"], 0.8, places=6)

    def test_unverifiable_share_is_reported(self):
        records = [rec(0.8, "TRUE_POSITIVE")] + [rec(0.8, "UNVERIFIABLE") for _ in range(3)]
        out = C.calibration_error(records)
        self.assertEqual(out["verified"], 1)
        self.assertEqual(out["excluded_unverifiable"], 3)
        self.assertEqual(out["excluded_share"], 0.75)


class ReliabilityBins(unittest.TestCase):
    def test_every_bin_is_present_even_when_empty(self):
        bins = C.reliability_bins([rec(0.85, "TRUE_POSITIVE")])
        self.assertEqual(len(bins), 10)
        self.assertEqual(bins["0.8-0.9"]["produced"], 1)
        self.assertEqual(bins["0.0-0.1"]["produced"], 0,
                         "an empty bin must be shown as empty, not omitted")

    def test_a_confidence_of_one_lands_in_the_top_bin(self):
        bins = C.reliability_bins([rec(1.0, "TRUE_POSITIVE")])
        self.assertEqual(bins["0.9-1.0"]["produced"], 1)


class Thresholds(unittest.TestCase):
    def test_raising_the_threshold_trades_coverage_for_precision(self):
        records = [rec(0.98, "TRUE_POSITIVE") for _ in range(10)]
        records += [rec(0.6, "FALSE_POSITIVE") for _ in range(10)]
        rows = {r["threshold"]: r for r in C.thresholds(records, [0.0, 0.9])}
        self.assertEqual(rows[0.0]["precision"], 0.5)
        self.assertEqual(rows[0.9]["precision"], 1.0)
        self.assertEqual(rows[0.9]["coverage_of_verified"], 0.5)
        self.assertEqual(rows[0.9]["false_positives_admitted"], 0)


class PathAgreement(unittest.TestCase):
    def test_a_declared_parameter_accepts_a_concrete_value(self):
        self.assertIs(L.paths_agree("/admin/cost-overrides/gpt-4o",
                                    "/admin/cost-overrides/{model}"), True)

    def test_a_static_segment_must_match(self):
        self.assertIs(L.paths_agree("/a/b", "/a/c"), False)

    def test_segment_counts_must_match(self):
        self.assertIs(L.paths_agree("/a", "/a/b"), False)

    def test_an_unknown_client_value_against_a_literal_is_not_decided(self):
        self.assertEqual(L.paths_agree("/user/projects/${id}", "/user/projects/create"),
                         L.UNKNOWN_AGAINST_LITERAL)

    def test_a_query_string_is_not_part_of_the_path(self):
        self.assertIs(L.paths_agree("/v1/customers/search?query=x", "/v1/{kind}/search"), True)

    def test_an_absolute_url_is_reduced_to_its_path(self):
        self.assertEqual(L.request_path("https://example.com/api/orders"), "/api/orders")


class HoldoutSplit(unittest.TestCase):
    def test_the_split_is_deterministic_and_ignores_the_label(self):
        sys.path.insert(0, HERE)
        import build_dataset as B
        base = {"repository": "r", "kind": "http-call", "at": "a.ts:1", "edge": 7}
        first = B.holdout_bucket({**base, "label": "TRUE_POSITIVE"}, "salt")
        second = B.holdout_bucket({**base, "label": "FALSE_POSITIVE"}, "salt")
        self.assertEqual(first, second, "the split must not be able to see the outcome")
        self.assertEqual(first, B.holdout_bucket(base, "salt"), "and must be deterministic")

    def test_both_buckets_are_produced(self):
        import build_dataset as B
        buckets = {B.holdout_bucket(
            {"repository": "r", "kind": "k", "at": f"f:{i}", "edge": i}, "salt")
            for i in range(200)}
        self.assertEqual(buckets, {"development", "holdout"})


class CorruptedArtifacts(unittest.TestCase):
    def test_a_dataset_without_records_yields_no_metrics(self):
        out = C.calibration_error([])
        self.assertIsNone(out["ece"])
        self.assertEqual(out["verified"], 0)

    def test_summarise_handles_an_empty_group(self):
        s = C.summarise([])
        self.assertEqual(s["produced"], 0)
        self.assertIsNone(s["observed_accuracy"])



class PinnedCommits(unittest.TestCase):
    """Check 3 of verify_integrity.py: every repository at its pinned commit.

    A checkout git cannot read verifies nothing, so it must fail the check.
    Skipping it let a run against no checkouts at all pass (#192).
    """

    CHECK = "every repository is at its pinned commit"
    DATASET = os.path.join(os.path.dirname(os.path.dirname(HERE)),
                           "benchmarks", "m08", "results", "dataset.json")

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="cartograph integrity ")
        self.addCleanup(__import__("shutil").rmtree, self.tmp, ignore_errors=True)

    def pinned_check(self, dataset, mirror):
        import verify_integrity as V
        return next(c for c in V.run(dataset, [], mirror) if c["check"] == self.CHECK)

    def dataset_pinning(self, commits):
        """The committed dataset with its pins replaced, written to a temp file."""
        with open(self.DATASET, encoding="utf-8") as handle:
            data = json.load(handle)
        data["bound_to"]["repository_commits"] = commits
        path = os.path.join(self.tmp, "dataset.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(data, handle)
        return path

    def checkout(self, name):
        """A one-commit git repository under the temp mirror; returns its HEAD."""
        import subprocess
        repo = os.path.join(self.tmp, "mirror", name)
        os.makedirs(repo)
        with open(os.path.join(repo, "app.py"), "w", encoding="utf-8") as handle:
            handle.write("def f():\n    pass\n")

        def git(*args):
            return subprocess.run(
                ["git", "-C", repo, "-c", "user.name=test", "-c", "user.email=test@invalid",
                 "-c", "commit.gpgsign=false", *args],
                capture_output=True, text=True, check=True).stdout.strip()

        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "init")
        return git("rev-parse", "HEAD")

    def test_a_mirror_with_no_checkouts_fails(self):
        # The reproduction from #192, against the committed dataset.
        check = self.pinned_check(self.DATASET, os.path.join(self.tmp, "does-not-exist"))
        self.assertFalse(check["passed"])
        with open(self.DATASET, encoding="utf-8") as handle:
            pinned = json.load(handle)["bound_to"]["repository_commits"]
        self.assertEqual(sorted(check["detail"]["unreadable"]), sorted(pinned))
        self.assertEqual(check["detail"]["mismatched"], [])

    def test_a_directory_that_is_not_a_checkout_fails(self):
        os.makedirs(os.path.join(self.tmp, "mirror", "demo"))
        check = self.pinned_check(self.dataset_pinning({"demo": "0" * 40}),
                                  os.path.join(self.tmp, "mirror"))
        self.assertFalse(check["passed"])
        self.assertIn("demo", check["detail"]["unreadable"] + [
            m["repository"] for m in check["detail"]["mismatched"]])

    def test_one_missing_checkout_among_readable_ones_fails(self):
        head = self.checkout("demo")
        check = self.pinned_check(self.dataset_pinning({"demo": head, "absent": "0" * 40}),
                                  os.path.join(self.tmp, "mirror"))
        self.assertFalse(check["passed"])
        self.assertEqual(check["detail"]["unreadable"], ["absent"])
        self.assertEqual(check["detail"]["mismatched"], [])

    def test_a_checkout_at_the_pinned_commit_passes(self):
        head = self.checkout("demo")
        check = self.pinned_check(self.dataset_pinning({"demo": head}),
                                  os.path.join(self.tmp, "mirror"))
        self.assertTrue(check["passed"], check)
        self.assertEqual(check["detail"], {"mismatched": [], "unreadable": []})

    def test_a_checkout_at_another_commit_fails_as_mismatched(self):
        head = self.checkout("demo")
        check = self.pinned_check(self.dataset_pinning({"demo": "0" * 40}),
                                  os.path.join(self.tmp, "mirror"))
        self.assertFalse(check["passed"])
        self.assertEqual(check["detail"]["mismatched"],
                         [{"repository": "demo", "pinned": "0" * 40, "actual": head}])

    def test_a_dataset_that_pins_nothing_verifies_nothing(self):
        # Nothing to compare is not a pass: the check cannot detect its attack.
        check = self.pinned_check(self.dataset_pinning({}), os.path.join(self.tmp, "mirror"))
        self.assertFalse(check["passed"])

    def test_the_command_exits_non_zero_without_checkouts(self):
        import subprocess
        proc = subprocess.run(
            [sys.executable, os.path.join(HERE, "verify_integrity.py"),
             "--dataset", self.DATASET, "--mirror", os.path.join(self.tmp, "does-not-exist")],
            capture_output=True, text=True, check=False)
        self.assertEqual(proc.returncode, 1, proc.stdout)
        self.assertIn(f"[FAIL] {self.CHECK}", proc.stdout)


class BareOutFilename(unittest.TestCase):
    """`--out name.json` with no directory part is written to the working directory (#211)."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="cartograph out ")
        self.addCleanup(__import__("shutil").rmtree, self.tmp, ignore_errors=True)

    def run_script(self, script, *args):
        import subprocess
        return subprocess.run([sys.executable, os.path.join(HERE, script), *args],
                              cwd=self.tmp, capture_output=True, text=True, check=False)

    def test_calibrate_writes_a_bare_filename(self):
        dataset = os.path.join(self.tmp, "dataset.json")
        with open(dataset, "w", encoding="utf-8") as handle:
            json.dump({"bound_to": {}, "records": []}, handle)
        proc = self.run_script("calibrate.py", "--dataset", dataset, "--out", "cal.json")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertTrue(os.path.exists(os.path.join(self.tmp, "cal.json")))

    def test_build_dataset_writes_a_bare_filename(self):
        corpus = os.path.join(self.tmp, "corpus.json")
        measurement = os.path.join(self.tmp, "measurement.json")
        with open(corpus, "w", encoding="utf-8") as handle:
            json.dump({"repositories": []}, handle)
        with open(measurement, "w", encoding="utf-8") as handle:
            json.dump({"toolchain": {"cartograph_commit": "x", "cartograph_tree_clean": True}},
                      handle)
        proc = self.run_script("build_dataset.py", "--corpus", corpus, "--raw", self.tmp,
                               "--mirror", self.tmp, "--measurement", measurement,
                               "--out", "dataset.out.json")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertTrue(os.path.exists(os.path.join(self.tmp, "dataset.out.json")))


if __name__ == "__main__":
    unittest.main(verbosity=2)
