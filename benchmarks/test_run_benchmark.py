#!/usr/bin/env python3
"""Tests for run_benchmark.py's measurement on each platform (#211).

Standard library `unittest`; no dependency is added for testing. Run directly.

The harness used to launch `/usr/bin/time -l` everywhere. On Windows there is
no `/usr/bin/time`, so the run died with a traceback and wrote nothing; GNU
`time` on Linux has no `-l`, so every repository came back ANALYSIS_FAILED.
Peak memory is now read where the platform's `time` reports it and recorded
as null where it does not, never guessed.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import run_benchmark as R  # noqa: E402

REAL_EXISTS = os.path.exists

GNU_TIME = (
    "\tCommand being timed: \"cartograph match --json demo\"\n"
    "\tMaximum resident set size (kbytes): 2048\n"
    "\tExit status: 0\n"
)
BSD_TIME = (
    "        0.10 real         0.05 user         0.01 sys\n"
    "           3145728  maximum resident set size\n"
)


class FakeRun:
    """Stands in for subprocess.run, recording every command it is given."""

    def __init__(self, timer=None, direct=None):
        self.calls = []
        self.timer = timer      # (returncode, stderr), or an exception to raise
        self.direct = direct or (0, "")

    def __call__(self, argv, **kwargs):
        self.calls.append(list(argv))
        if argv[0] == "/usr/bin/time":
            if isinstance(self.timer, BaseException):
                raise self.timer
            code, stderr = self.timer
        else:
            code, stderr = self.direct
        return subprocess.CompletedProcess(argv, code, stdout="{}", stderr=stderr)


def measure(system, fake, time_installed=True):
    exists = (lambda p: time_installed if p == "/usr/bin/time" else REAL_EXISTS(p))
    with mock.patch.object(R.subprocess, "run", fake), \
            mock.patch.object(R.os.path, "exists", side_effect=exists):
        return R.measure("cartograph", "demo", system=system)


class Measure(unittest.TestCase):
    COMMAND = ["cartograph", "match", "--json", "demo"]

    def test_linux_uses_gnu_time_verbose_and_reads_kilobytes(self):
        fake = FakeRun(timer=(0, GNU_TIME))
        proc, _, peak = measure("Linux", fake)
        self.assertEqual(fake.calls, [["/usr/bin/time", "-v"] + self.COMMAND])
        self.assertEqual(proc.returncode, 0)
        self.assertEqual(peak, 2048 * 1024)

    def test_macos_uses_bsd_time_and_reads_bytes(self):
        fake = FakeRun(timer=(0, BSD_TIME))
        _, _, peak = measure("Darwin", fake)
        self.assertEqual(fake.calls, [["/usr/bin/time", "-l"] + self.COMMAND])
        self.assertEqual(peak, 3145728)

    def test_windows_runs_the_binary_directly_with_no_peak(self):
        fake = FakeRun()
        proc, elapsed, peak = measure("Windows", fake)
        self.assertEqual(fake.calls, [self.COMMAND])
        self.assertEqual(proc.returncode, 0)
        self.assertIsNone(peak)
        self.assertGreaterEqual(elapsed, 0)

    def test_a_platform_without_a_known_time_format_records_no_peak(self):
        # FreeBSD's `time -l` reports kilobytes, macOS's bytes: a figure in an
        # unknown unit is not recorded.
        fake = FakeRun(timer=(0, BSD_TIME))
        _, _, peak = measure("FreeBSD", fake)
        self.assertEqual(fake.calls, [self.COMMAND])
        self.assertIsNone(peak)

    def test_linux_without_usr_bin_time_runs_directly(self):
        fake = FakeRun(timer=(0, GNU_TIME))
        _, _, peak = measure("Linux", fake, time_installed=False)
        self.assertEqual(fake.calls, [self.COMMAND])
        self.assertIsNone(peak)

    def test_a_time_that_cannot_be_launched_falls_back(self):
        fake = FakeRun(timer=PermissionError("not executable"))
        proc, _, peak = measure("Linux", fake)
        self.assertEqual(fake.calls[-1], self.COMMAND)
        self.assertEqual(proc.returncode, 0)
        self.assertIsNone(peak)

    def test_a_time_that_rejects_its_flag_falls_back(self):
        # A `time` that is not the one expected (busybox, say) fails before
        # running anything; that is not the analysis failing.
        fake = FakeRun(timer=(1, "time: invalid option -- 'v'\n"))
        proc, _, peak = measure("Linux", fake)
        self.assertEqual(fake.calls, [["/usr/bin/time", "-v"] + self.COMMAND, self.COMMAND])
        self.assertEqual(proc.returncode, 0)
        self.assertNotIn("invalid option", proc.stderr)
        self.assertIsNone(peak)

    def test_a_failed_analysis_under_time_is_not_rerun(self):
        # GNU time reports the child's usage and exit status when it fails:
        # the failure is the result.
        fake = FakeRun(timer=(101, "panicked\n" + GNU_TIME))
        proc, _, peak = measure("Linux", fake)
        self.assertEqual(len(fake.calls), 1)
        self.assertEqual(proc.returncode, 101)
        self.assertEqual(peak, 2048 * 1024)

    def test_a_failed_analysis_without_time_stays_failed(self):
        fake = FakeRun(direct=(101, "panicked\n"))
        proc, _, peak = measure("Windows", fake)
        self.assertEqual(proc.returncode, 101)
        self.assertIsNone(peak)

    def test_this_platform_does_not_raise(self):
        # The real thing, unpatched: Python is not Cartograph, so the analysis
        # fails, but measuring it must not.
        tmp = tempfile.mkdtemp(prefix="cartograph measure ")
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        proc, elapsed, _ = R.measure(sys.executable, tmp)
        self.assertNotEqual(proc.returncode, 0)
        self.assertGreaterEqual(elapsed, 0)


class CommandLine(unittest.TestCase):
    """The issue's two reproductions, end to end on this platform."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="cartograph benchmark ")
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        cwd = os.getcwd()
        self.addCleanup(os.chdir, cwd)
        os.chdir(self.tmp)

    def write(self, name, document):
        with open(os.path.join(self.tmp, name), "w", encoding="utf-8") as handle:
            json.dump(document, handle)
        return os.path.join(self.tmp, name)

    def main(self, corpus, out):
        argv = ["run_benchmark.py", "--corpus", corpus, "--binary", sys.executable,
                "--mirror", os.path.join(self.tmp, "mirror"), "--raw", os.path.join(self.tmp, "raw"),
                "--pass-number", "1", "--out", out]
        with mock.patch.object(sys, "argv", argv), \
                mock.patch.object(R, "toolchain_metadata", return_value={}), \
                mock.patch.object(sys, "stderr", new_callable=lambda: open(os.devnull, "w")):
            try:
                return R.main()
            finally:
                sys.stderr.close()

    def test_a_bare_out_filename_is_written(self):
        status = self.main(self.write("empty.json", {"repositories": []}), "r.json")
        self.assertEqual(status, 0)
        with open(os.path.join(self.tmp, "r.json"), encoding="utf-8") as handle:
            self.assertEqual(json.load(handle)["repositories"], [])

    def test_a_repository_is_analysed_and_the_result_written(self):
        repo = os.path.join(self.tmp, "mirror", "demo")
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
        corpus = self.write("corpus.json", {"repositories": [
            {"name": "demo", "repository": "x", "commit": git("rev-parse", "HEAD"),
             "analysis_root": "."}]})

        status = self.main(corpus, os.path.join("out", "r.json"))

        # Python is not Cartograph: the analysis fails, and that is recorded
        # as the result rather than raised.
        self.assertEqual(status, 1)
        with open(os.path.join(self.tmp, "out", "r.json"), encoding="utf-8") as handle:
            rows = json.load(handle)["repositories"]
        self.assertEqual([(r["name"], r["status"]) for r in rows], [("demo", "ANALYSIS_FAILED")])



def printing(data, stream="stdout", status=0):
    """A command that writes these exact bytes."""
    code = f"import sys; sys.{stream}.buffer.write({data!r}); sys.exit({status})"
    return [sys.executable, "-c", code]


class OutputEncoding(unittest.TestCase):
    """The analyser writes UTF-8, whatever the locale's code page is (#274)."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="cartograph encoding ")
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        os.makedirs(os.path.join(self.tmp, "mirror", "demo", ".git"))

    def analyse(self, match, normalize=None):
        """`analyse` over real child processes that print the given bytes."""
        commands = {"match": match, "normalize": normalize}
        real = subprocess.run

        def fake(argv, **kwargs):
            if argv[0] == "git":
                return subprocess.CompletedProcess(argv, 0, stdout="0" * 40, stderr="")
            return real(commands[argv[1]], **kwargs)

        args = argparse.Namespace(mirror=os.path.join(self.tmp, "mirror"), binary="cartograph",
                                  raw=os.path.join(self.tmp, "raw"))
        entry = {"name": "demo", "repository": "x", "commit": "0" * 40, "analysis_root": "."}
        with mock.patch.object(R.subprocess, "run", fake), \
                mock.patch.object(R, "PEAK_RSS_TIMERS", {}):
            return R.analyse(entry, args, {})

    def documents(self, route):
        totals = dict.fromkeys(
            ["files", "backend_routes", "client_calls", "exact", "strong", "ambiguous",
             "no_match", "unsupported", "dynamic_resolved", "dynamic_partial", "orm_models",
             "orm_tables", "orm_ambiguous", "orm_edges", "route_declarations"], 0)
        graph = {"edges": [], "node_count": 0, "edge_count": 0}
        document = {"totals": totals, "graph": graph, "elapsed_ms": 1, "route": route}
        return json.dumps(document, ensure_ascii=False).encode("utf-8")

    def test_a_non_ascii_route_is_recorded_as_written(self):
        # `é` was recorded as two characters; `Ł` holds a byte cp1252 does not
        # define, which lost the output and ended the run in a traceback.
        for route in ("/api/café", "/api/Łódź", "/api/文档"):
            with self.subTest(route=route):
                command = printing(self.documents(route))
                row = self.analyse(command, command)
                self.assertEqual((row["status"], row["normalize"]["status"]), ("OK", "OK"))
                for name in ("demo.json", "demo.normalize.json"):
                    with open(os.path.join(self.tmp, "raw", name), encoding="utf-8") as handle:
                        self.assertEqual(json.load(handle)["route"], route)

    def test_output_that_is_not_utf_8_is_a_status(self):
        bad = printing(b'{"route": "/caf\xe9"}')
        row = self.analyse(bad)
        self.assertEqual(row["status"], "BAD_OUTPUT")
        self.assertIn("not UTF-8: byte 0xe9 at character 15", row["error"])
        self.assertFalse(os.path.exists(os.path.join(self.tmp, "raw", "demo.json")))

        row = self.analyse(printing(self.documents("/a")), bad)
        self.assertEqual(row["normalize"]["status"], "NORMALIZE_BAD_OUTPUT")
        self.assertIn("not UTF-8", row["normalize"]["error"])

    def test_a_failures_stderr_is_kept_readable(self):
        row = self.analyse(printing("Łódź ".encode() + b"\xff", stream="stderr", status=3))
        self.assertEqual(row["status"], "ANALYSIS_FAILED")
        self.assertEqual(row["stderr_tail"], "Łódź \ufffd")


class RecordedPath(unittest.TestCase):
    """Results may be written to another drive than the checkout's."""

    def test_a_path_in_the_repository_is_relative(self):
        inside = os.path.join(R.ROOT, "benchmarks", "raw", "demo.json")
        self.assertEqual(R.recorded_path(inside), os.path.join("benchmarks", "raw", "demo.json"))

    def test_a_path_with_no_relative_form_is_recorded_in_full(self):
        path = os.path.abspath("demo.json")
        with mock.patch.object(R.os.path, "relpath", side_effect=ValueError("another mount")):
            recorded = R.recorded_path(path)
        self.assertEqual(recorded, path)
        self.assertEqual(os.path.join(R.ROOT, recorded), path)


class MissingBinary(unittest.TestCase):
    """A `--binary` that does not exist is refused before anything runs."""

    def test_a_missing_binary_is_one_error_line_and_nothing_runs(self):
        tmp = tempfile.mkdtemp(prefix="cartograph benchmark ")
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        corpus = os.path.join(tmp, "corpus.json")
        with open(corpus, "w", encoding="utf-8") as handle:
            json.dump({"repositories": [{"name": "demo", "repository": "x",
                                         "commit": "0" * 40, "analysis_root": "."}]}, handle)
        missing = os.path.join(tmp, "no-such-cartograph")
        out = os.path.join(tmp, "r.json")
        proc = subprocess.run(
            [sys.executable, os.path.join(HERE, "run_benchmark.py"), "--corpus", corpus,
             "--binary", missing, "--mirror", tmp, "--raw", os.path.join(tmp, "raw"),
             "--pass-number", "1", "--out", out],
            capture_output=True, text=True, check=False)
        self.assertEqual(proc.returncode, 2, proc.stderr)
        lines = proc.stderr.strip().splitlines()
        self.assertEqual(len(lines), 1, proc.stderr)
        self.assertIn(missing, lines[0])
        self.assertFalse(os.path.exists(out))

    def test_no_timer_or_analysis_runs_for_a_missing_binary(self):
        fake = FakeRun(timer=(0, GNU_TIME))
        argv = ["run_benchmark.py", "--binary", os.path.join(HERE, "no-such-cartograph"),
                "--mirror", HERE, "--raw", HERE, "--pass-number", "1", "--out", "r.json"]
        with mock.patch.object(sys, "argv", argv), \
                mock.patch.object(R.subprocess, "run", fake), \
                mock.patch.object(sys, "stderr", new_callable=lambda: open(os.devnull, "w")):
            try:
                status = R.main()
            finally:
                sys.stderr.close()
        self.assertEqual(status, 2)
        self.assertEqual(fake.calls, [])


if __name__ == "__main__":
    unittest.main()
