#!/usr/bin/env python3
"""Tests for run_gates.py. Standard library `unittest`; run directly.

Each case builds a throwaway directory, usually a git repository, points the
gates at it, and reads what they reported. Credential-shaped strings are
assembled at runtime and never written here as literals: QG-005 scans this
file too, and a credential-shaped literal in a test is still one in the
history.
"""

from __future__ import annotations

import io
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import run_gates as G  # noqa: E402


def groq_key():
    return "gsk" + "_" + "A1b2C3d4e5" * 5


def github_fine_grained_token():
    return "github" + "_pat_" + "11ABCDEFG0" * 4


def github_classic_token():
    return "ghp" + "_" + "x1Y2z3" * 6


def machine_path():
    return "/Users" + "/alice/projects/app/"


def remove_tree(path):
    # git writes its objects read-only, which `rmtree` refuses on Windows.
    for here, _, files in os.walk(path):
        for name in files:
            target = os.path.join(here, name)
            # `chmod` follows a link: a dangling one has nothing to make
            # writable, and `rmtree` removes the link itself.
            if not os.path.islink(target):
                os.chmod(target, stat.S_IREAD | stat.S_IWRITE)
    shutil.rmtree(path)


class Qg005(unittest.TestCase):
    def setUp(self):
        self.repo = tempfile.mkdtemp(prefix="qg005-")
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        self.saved_root = G.ROOT
        G.ROOT = self.repo

    def tearDown(self):
        G.ROOT = self.saved_root
        remove_tree(self.repo)

    def write(self, rel, content):
        path = os.path.join(self.repo, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        data = content if isinstance(content, bytes) else content.encode("utf-8")
        with open(path, "wb") as fh:
            fh.write(data)

    def track(self, rel, content):
        self.write(rel, content)
        subprocess.run(["git", "-C", self.repo, "add", "--", rel], check=True)

    def problems(self):
        with redirect_stdout(io.StringIO()):
            G.qg005()
        gate_id, _, problems = G.RESULTS.pop()
        self.assertEqual(gate_id, "QG-005")
        return problems

    # What the gate must report.

    def test_a_groq_key_in_a_typescript_file_is_reported(self):
        # The one credential Cartograph handles (cartograph-ask, M16), in the
        # language its desktop is written in. Before: neither the pattern nor
        # the file type was checked.
        self.track("desktop/src/client.ts", f'const key = "{groq_key()}";\n')
        self.assertEqual(self.problems(), ["Groq API key pattern in desktop/src/client.ts"])

    def test_a_groq_key_in_a_rust_file_is_reported(self):
        self.track("crates/x/src/lib.rs", f'const KEY: &str = "{groq_key()}";\n')
        self.assertEqual(self.problems(), ["Groq API key pattern in crates/x/src/lib.rs"])

    def test_a_github_fine_grained_token_is_reported(self):
        self.track("notes.md", f"token: {github_fine_grained_token()}\n")
        self.assertEqual(self.problems(), ["GitHub fine-grained token pattern in notes.md"])

    def test_every_tracked_file_is_scanned_whatever_its_extension(self):
        # The definition says every tracked file. An extension list is what
        # let 128 TypeScript, JavaScript, Vue, HTML and CSS files go unread.
        for rel in ["web/a.ts", "web/b.tsx", "web/c.mts", "web/d.cts", "web/e.js",
                    "web/f.mjs", "web/g.cjs", "web/h.vue", "web/i.html", "web/j.css",
                    "web/k.svg", "Cargo.lock", "web/l.unknownext"]:
            with self.subTest(rel=rel):
                self.track(rel, f"x = '{github_classic_token()}'\n")
                self.assertEqual(
                    self.problems(), [f"GitHub personal access token pattern in {rel}"])
                subprocess.run(["git", "-C", self.repo, "rm", "-q", "--cached", "--", rel],
                               check=True)

    def test_a_machine_path_in_an_html_file_is_reported(self):
        self.track("site/index.html", f'<a href="file://{machine_path()}x">x</a>\n')
        problems = self.problems()
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("machine-specific path"), problems)
        self.assertTrue(problems[0].endswith("in site/index.html"), problems)

    def test_a_key_inside_a_binary_file_is_reported(self):
        # Every tracked file means binary ones too: the text in a committed
        # binary is in the history like any other.
        self.track("assets/blob.bin", b"\x89PNG\x00\x00\xff\xfe" + groq_key().encode() + b"\x00")
        self.assertEqual(self.problems(), ["Groq API key pattern in assets/blob.bin"])

    def test_a_credential_shaped_file_is_still_reported(self):
        self.track(".env", "NOTHING=here\n")
        self.assertEqual(self.problems(), ["credential-shaped file tracked: .env"])

    # What the gate must not report.

    def test_a_clean_repository_passes(self):
        self.track("web/app.ts", "export const add = (a: number, b: number) => a + b;\n")
        self.track("web/logo.png", b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00")
        self.assertEqual(self.problems(), [])

    def test_a_key_assembled_at_runtime_is_not_reported(self):
        # The form the repository's own fixtures use, which keeps them clean.
        self.track("tests/fixture.rs",
                   'let key = format!("{}{}", "gsk_", "abcdefghijklmnopqrstuvwxyz0123456789");\n')
        self.assertEqual(self.problems(), [])

    def test_a_prefix_without_a_key_is_not_reported(self):
        self.track("docs/keys.md", "Groq keys start with `gsk_`; fine-grained "
                   "GitHub tokens with `github_pat_`.\n")
        self.assertEqual(self.problems(), [])

    def test_an_untracked_file_is_not_scanned(self):
        self.write("scratch/local.ts", f'const key = "{groq_key()}";\n')
        self.assertEqual(self.problems(), [])

    def test_a_checkout_with_nothing_tracked_passes(self):
        # git listed the files and there are none: nothing to report, and no
        # reason to refuse.
        self.assertEqual(self.problems(), [])


class MachinePaths(unittest.TestCase):
    """Which text QG-005 reads as a machine-specific path (#260).

    Its pattern knew lower-case home names and `C:` with backslashes only, so
    a capitalised home, a mounted volume and any other drive passed. Paths are
    joined at runtime here for the reason credentials are.
    """

    write = Qg005.write
    track = Qg005.track
    problems = Qg005.problems
    setUp = Qg005.setUp
    tearDown = Qg005.tearDown

    @staticmethod
    def windows(*parts, sep="\\"):
        return sep.join(parts)

    def assert_found(self, texts):
        for text in texts:
            with self.subTest(text=text):
                self.assertEqual(len(G.machine_paths(text)), 1, G.machine_paths(text))

    def assert_not_found(self, texts):
        for text in texts:
            with self.subTest(text=text):
                self.assertEqual(G.machine_paths(text), [])

    def test_the_gate_reports_each_form(self):
        self.track("a.md", "Notes: " + "/Users" + "/Alice/projects/app/\n")
        self.track("b.md", "Mounted at " + "/Volumes" + "/Work/code/app/\n")
        self.track("c.md", "Raw output at " + "D:" + "/WorkSpace/reviews/x\n")
        self.track("d.md", "Home is " + "C:" + "/Users" + "/alice/AppData/x\n")
        self.track("e.md", f"Control: {machine_path()}\n")
        self.assertEqual([p.rsplit(" ", 1)[1] for p in self.problems()],
                         ["a.md", "b.md", "c.md", "d.md", "e.md"])

    def test_homes_and_volumes(self):
        self.assert_found([
            "/Users" + "/Alice/app/",
            "/Users" + "/José/app/",
            "/home" + "/Bob/app",
            "/Volumes" + "/My Disk 2/app",
            "/c" + "/Users" + "/Alice/app",
            "/mnt/c" + "/Users" + "/Alice/app",
            "file://" + "/Users" + "/Alice/app",
            "-I" + "/Users" + "/Alice/include",
            "http://localhost:5173/@fs" + "/Users" + "/Alice/app/",
        ])

    def test_windows_drives_with_either_separator(self):
        for sep in ("\\", "\\\\", "/", "\\/"):
            self.assert_found([
                self.windows("C:", "Users", "Alice", "app", sep=sep),
                self.windows("c:", "users", "alice", "app", sep=sep),
                self.windows("D:", "Code", "app", sep=sep),
                self.windows("e:", "My Files (old)", "app", sep=sep),
                '"root": "' + self.windows("D:", "Code", "app", sep=sep) + '"',
            ])
        self.assert_found([
            self.windows("C:", "Users", "alice"),
            self.windows("\\\\?", "D:", "Code", "app"),
            # The `n` before the drive ends an escape, not a word.
            '"at\\n' + "D:" + '/Code/app"',
        ])

    def test_a_placeholder_does_not_hide_the_path_after_it(self):
        self.assert_found(["D:" + "/dev" + "/Users" + "/alice/app/"])

    def test_placeholders_pass(self):
        self.assert_not_found([
            "/Users/<name>/app/", "/Users/.../", "/home/user/app/", "/home/dev/app/",
            "C:/path/to/repo/", "D:\\path\\to\\repo\\",
            "/Volumes/<your-volume>/x/", "/Volumes/External/app/", "/Volumes/...",
            self.windows("C:", "Users", "<name>", "app"),
            self.windows("C:", "Users", "...", "app"),
            self.windows("C:", "Users", "%USERNAME%", "app"),
            self.windows("C:", "Users", "username", "app", sep="\\\\"),
            self.windows("C:", "Users", "dev"),
            self.windows("C:", "workspace", "acme-secret"),
            "D:/dev/app/", "D:/<folder>/app/",
        ])

    def test_folders_every_machine_has_pass(self):
        self.assert_not_found([
            "C:/Program Files/Git/", self.windows("C:", "Windows", "System32"),
            self.windows("C:", "Program Files (x86)", "x"), "/Users/Shared/app/",
        ])

    def test_addresses_and_routes_pass(self):
        self.assert_not_found([
            "http://example.org/a/b/", "s3://bucket/a/b/", "x://foo/bar/",
            "https://host.org/Users/List/", "https://host.org:8080/Users/List/",
            "src/Users/Models/user.cs", "../Users/Models/user.cs", "/Users/1/",
            "GET:/users/42/", "POST:/users/list/",
        ])

    def test_ordinary_text_and_code_pass(self):
        self.assert_not_found([
            "x:/ in text", "a ratio of a:/b", "$X:/app/bin/", "%s:/foo/bar/",
            "{a:/foo/g}", "PWD:/app/bin/",
            # Escapes in a string or a pattern, not folders.
            '"class A:\\n    pass\\n"', '"with x as c:\\n  y\\n"',
            r"\d\d:\d\d:\d\d", r"x:\s*\w", r"x:\u0041\u0042",
        ])


class ActiveMilestone(unittest.TestCase):
    """QG-007 and QG-009 follow `current_milestone` and its `status` (#259, #273).

    QG-009 took an unregistered milestone for one not started and checked
    nothing, while M17 was in progress with merged work. QG-007 looked for the
    literal `M04`.
    """

    REFUSAL = "#[test]\nfn refuses() {\n    assert!(x.is_none());\n}\n"
    PLAIN = "#[test]\nfn works() {\n    assert_eq!(x, 1);\n}\n"
    OWN = "crates/a/tests/own.rs"
    FINDINGS = "### Verification findings\n" + "Ran the suite on a real repository. " * 5

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="milestone-")
        self.addCleanup(remove_tree, self.dir)
        patcher = mock.patch.object(G, "ROOT", self.dir)
        patcher.start()
        self.addCleanup(patcher.stop)

    def write(self, rel, content):
        path = os.path.join(self.dir, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="") as fh:
            fh.write(content)

    def state(self, milestone, status, accepted=()):
        self.write("agentos/artifacts/project-state.yaml",
                   f"current_milestone: {milestone}\nstatus: {status}   # a comment\nmilestones:\n"
                   + "".join(f"  {m}:\n    status: ACCEPTED\n" for m in accepted))

    def run_gate(self, gate, table=None):
        out = io.StringIO()
        with mock.patch.object(G, "MILESTONE_TESTS", table or {}), redirect_stdout(out):
            gate()
        return out.getvalue(), G.RESULTS.pop()[2]

    # QG-009.

    def test_a_milestone_in_progress_without_registered_tests_fails(self):
        self.state("M18", "IN_PROGRESS")
        out, problems = self.run_gate(G.qg009)
        self.assertEqual(
            problems, ["M18 is IN_PROGRESS but has no test files in MILESTONE_TESTS"])
        self.assertNotIn("not yet started", out)

    def test_other_milestones_tests_do_not_stand_in_for_its_own(self):
        self.state("M18", "IN_PROGRESS", accepted=["M17"])
        self.write(self.OWN, self.REFUSAL)
        self.write("crates/a/tests/new.rs", self.REFUSAL)
        _, problems = self.run_gate(G.qg009, {"M17": [self.OWN]})
        self.assertEqual(
            problems, ["M18 is IN_PROGRESS but has no test files in MILESTONE_TESTS"])

    def test_a_milestone_in_progress_is_checked_and_says_what_is_due(self):
        self.state("M18", "IN_PROGRESS")
        self.write(self.OWN, self.REFUSAL)
        out, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(problems, [])
        self.assertIn("M18 is in progress; not checked, due at acceptance", out)
        self.assertNotIn("not yet started", out)

    def test_the_refusal_ratio_applies_while_in_progress(self):
        self.state("M18", "IN_PROGRESS")
        self.write(self.OWN, self.PLAIN * 8 + self.REFUSAL)
        _, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("only 1 of 9 tests assert a refusal", problems[0])

    def test_the_invariants_apply_while_in_progress(self):
        self.state("M18", "IN_PROGRESS")
        self.write(self.OWN, self.REFUSAL)
        self.write("crates/cartograph-resolver/src/edge.rs", "")
        _, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(len([p for p in problems if "invariant" in p]), 3, problems)

    def test_a_new_file_is_counted_as_the_milestones_in_progress(self):
        self.state("M18", "IN_PROGRESS")
        self.write(self.OWN, self.REFUSAL)
        self.write("crates/a/tests/new.rs", self.PLAIN * 8)
        out, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertIn("crates/a/tests/new.rs", out)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("only 1 of 9 tests", problems[0])

    def test_an_entry_written_early_is_checked(self):
        self.state("M18", "IN_PROGRESS")
        self.write(self.OWN, self.REFUSAL)
        self.write("CHECKPOINTS.md", "## M18 — Title\n")
        _, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(
            problems, ["M18 checkpoint has no '### Verification findings' section"])

    def test_an_accepted_milestone_needs_its_entry(self):
        self.state("M18", "ACCEPTED", accepted=["M18"])
        self.write(self.OWN, self.REFUSAL)
        _, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(problems, ["CHECKPOINTS.md has no entry for M18"])
        self.write("CHECKPOINTS.md", f"## M18 — Title\n\n{self.FINDINGS}\n")
        self.assertEqual(self.run_gate(G.qg009, {"M18": [self.OWN]})[1], [])

    def test_no_test_file_is_left_unregistered_after_acceptance(self):
        self.state("M18", "ACCEPTED", accepted=["M18"])
        self.write(self.OWN, self.REFUSAL)
        self.write("crates/a/tests/new.rs", self.REFUSAL)
        self.write("CHECKPOINTS.md", f"## M18 — Title\n\n{self.FINDINGS}\n")
        _, problems = self.run_gate(G.qg009, {"M18": [self.OWN]})
        self.assertEqual(problems, ["1 test file(s) belong to no milestone in "
                                    "MILESTONE_TESTS: crates/a/tests/new.rs"])

    def test_a_milestone_not_started_is_not_asked_for_evidence(self):
        self.state("M18", "NOT_STARTED", accepted=["M17"])
        self.write(self.OWN, self.REFUSAL)
        out, problems = self.run_gate(G.qg009, {"M17": [self.OWN]})
        self.assertEqual(problems, [])
        self.assertIn("M18 not yet started", out)

    def test_not_started_is_not_believed_beside_new_tests(self):
        self.state("M18", "NOT_STARTED")
        self.write("crates/a/tests/new.rs", self.REFUSAL)
        out, problems = self.run_gate(G.qg009)
        self.assertNotIn("not yet started", out)
        self.assertTrue(any("crates/a/tests/new.rs" in p for p in problems), problems)

    def test_a_missing_status_is_not_read_as_not_started(self):
        self.write("agentos/artifacts/project-state.yaml", "current_milestone: M18\n")
        out, problems = self.run_gate(G.qg009)
        self.assertNotIn("not yet started", out)
        self.assertIn("project-state.yaml gives no status for M18", problems)

    def test_the_table_is_held_to_the_ledger_and_the_tree(self):
        self.state("M18", "IN_PROGRESS", accepted=["M16", "M17"])
        self.write(self.OWN, self.REFUSAL)
        _, problems = self.run_gate(
            G.qg009, {"M16": ["crates/a/tests/gone.rs"], "M18": [self.OWN]})
        self.assertEqual(problems, [
            "M16 declares test files that do not exist: crates/a/tests/gone.rs",
            "M17 is accepted but has no test files in MILESTONE_TESTS",
        ])

    # QG-007.

    def track_changes(self, text):
        for rel in ("CHANGELOG.md", "CHECKPOINTS.md", "agentos/context/state.md"):
            self.write(rel, text)

    def test_an_entry_for_an_earlier_milestone_is_not_enough(self):
        self.state("M17", "IN_PROGRESS")
        self.track_changes("## M04 - done\n")
        _, problems = self.run_gate(G.qg007)
        self.assertEqual(problems, [
            f"{f} has no entry for the active milestone, M17"
            for f in ("CHANGELOG.md", "CHECKPOINTS.md", "agentos/context/state.md")])

    def test_a_range_ending_at_the_milestone_is_not_an_entry(self):
        self.state("M17", "IN_PROGRESS")
        for text in ("Definitions M00 – M17, the state", "definitions M00…M17;", "M170"):
            with self.subTest(text=text):
                self.track_changes(text)
                self.assertEqual(len(self.run_gate(G.qg007)[1]), 3)

    def test_an_entry_for_the_active_milestone_passes(self):
        self.state("M17", "IN_PROGRESS")
        self.track_changes("M00–M16 accepted; M17 in progress\n")
        self.assertEqual(self.run_gate(G.qg007)[1], [])

    def test_a_milestone_not_started_needs_only_the_state_file(self):
        self.state("M18", "NOT_STARTED")
        self.track_changes("M17\n")
        self.assertEqual(self.run_gate(G.qg007)[1], [
            "agentos/context/state.md has no entry for the active milestone, M18"])


class ArchitectureGate(unittest.TestCase):
    """Issue #275: a dependency counts however its manifest spells it."""

    def setUp(self):
        self.repo = tempfile.mkdtemp(prefix="qg006-")
        self.addCleanup(remove_tree, self.repo)
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        root = mock.patch.object(G, "ROOT", self.repo)
        root.start()
        self.addCleanup(root.stop)

    def problems(self, files):
        """What the gate says of a repository of these files, by path."""
        for name in subprocess.run(["git", "-C", self.repo, "ls-files"], capture_output=True, text=True).stdout.split():
            os.remove(os.path.join(self.repo, name))
        for name, text in files.items():
            path = os.path.join(self.repo, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as fh:
                fh.write(text if isinstance(text, bytes) else text.encode())
        subprocess.run(["git", "-C", self.repo, "add", "-A"], check=True, capture_output=True)
        with redirect_stdout(io.StringIO()):
            G.qg006()
        return G.RESULTS.pop()[2]

    def test_a_prohibited_crate_is_found_in_every_spelling(self):
        for text, crate in (
            ('[dependencies]\nneo4j = "0.1"\n', "neo4j"),
            ('[dependencies.sqlx]\nversion = "0.7"\n', "sqlx"),
            ('[dependencies]\ndb = { package = "diesel", version = "2" }\n', "diesel"),
            ('[dependencies.db]\npackage = "diesel"\nversion = "2"\n', "diesel"),
            ("[dependencies]\nredis.workspace = true\n", "redis"),
            ('[dependencies]\n"redis" = "0.25"\n', "redis"),
            ('[dev-dependencies]\nredis = "0.25"\n', "redis"),
            ('[build-dependencies.redis]\nversion = "0.25"\n', "redis"),
            ("[target.'cfg(unix)'.dependencies]\nredis = \"0.25\"\n", "redis"),
            ('[target.x86_64-pc-windows-msvc.dependencies.redis]\nversion = "0.25"\n', "redis"),
            ('[workspace.dependencies]\nredis = "0.25"\n', "redis"),
            ('dependencies = { redis = "0.25" }\n', "redis"),
            (b'\xef\xbb\xbf[dependencies]\r\nredis = "0.25"\r\n', "redis"),
        ):
            with self.subTest(text=text):
                self.assertEqual(self.problems({"crates/x/Cargo.toml": text}),
                                 [f"prohibited v1 dependency `{crate}` in crates/x/Cargo.toml"])

    def test_petgraph_stays_in_the_graph_crate(self):
        ours = "crates/cartograph-graph/Cargo.toml"
        for text in (
            '[dependencies]\npetgraph = "0.8"\n',
            '[dependencies.petgraph]\nversion = "0.8"\n',
            '[dependencies]\ngraphs = { package = "petgraph", version = "0.8" }\n',
        ):
            with self.subTest(text=text):
                self.assertEqual(self.problems({ours: text, "Cargo.toml": text}), [])
                self.assertEqual(self.problems({ours: text, "crates/x/Cargo.toml": text}),
                                 ["petgraph dependency outside cartograph-graph: crates/x/Cargo.toml"])

    def test_a_name_the_workspace_gives_is_the_crate_it_stands_for(self):
        root = '[workspace.dependencies]\ngraphs = { package = "petgraph", version = "0.8" }\n'
        inherits = "[dependencies]\ngraphs.workspace = true\n"
        found = ["petgraph dependency outside cartograph-graph: a/x/Cargo.toml"]
        self.assertEqual(self.problems({"Cargo.toml": root, "a/x/Cargo.toml": inherits}), found)
        # The nearest workspace is the crate's own, unless it names another.
        nearer = '[workspace.dependencies]\ngraphs = "1"\n'
        self.assertEqual(self.problems({"Cargo.toml": root, "a/Cargo.toml": nearer, "a/x/Cargo.toml": inherits}), [])
        named = '[package]\nworkspace = "../../b"\n' + inherits
        self.assertEqual(self.problems({"b/Cargo.toml": root, "a/x/Cargo.toml": named})[-1:],
                         ["petgraph dependency outside cartograph-graph: b/Cargo.toml"])
        self.assertIn(found[0], self.problems({"b/Cargo.toml": root, "a/x/Cargo.toml": named}))
        db = '[workspace.dependencies]\ndb = { package = "diesel", version = "2" }\n'
        outer = '[package]\nworkspace = "ws"\n[dependencies]\ndb.workspace = true\n'
        self.assertIn("prohibited v1 dependency `diesel` in Cargo.toml",
                      self.problems({"ws/Cargo.toml": db, "Cargo.toml": outer}))

    def test_the_core_crate_depends_on_no_other(self):
        for text in (
            '[dependencies]\ncartograph-graph = "0.1"\n',
            '[dependencies.cartograph-graph]\npath = "../cartograph-graph"\n',
            '[dependencies]\ng = { package = "cartograph-graph", path = "../g" }\n',
        ):
            with self.subTest(text=text):
                self.assertEqual(self.problems({"crates/cartograph-core/Cargo.toml": text}),
                                 ["cartograph-core depends on another cartograph crate"])
                self.assertEqual(self.problems({"crates/cartograph-cli/Cargo.toml": text}), [])

    def test_a_name_that_is_no_dependency_is_not_reported(self):
        for text in (
            '[dependencies]\nredis-protocol = "4"\nserde = { version = "1", features = ["redis"] }\n',
            '[features]\npetgraph = []\nredis = ["dep:serde"]\n',
            '[package.metadata.old-dependencies]\nredis = "a note"\n',
            "# [dependencies]\n# redis = 1\n",
        ):
            with self.subTest(text=text):
                self.assertEqual(self.problems({"crates/x/Cargo.toml": text}), [])
        self.assertEqual(self.problems({"notes/MyCargo.toml": "not TOML ["}), [])

    def test_a_manifest_that_is_not_read_fails_the_gate_and_hides_no_other(self):
        for text in ("[dependencies\n", b'[dependencies]\nx = "\xff"\n'):
            with self.subTest(text=text):
                first, second = self.problems({"a/Cargo.toml": text, "b/Cargo.toml": '[dependencies]\nredis = "1"\n'})
                self.assertIn("a/Cargo.toml is not read", first)
                self.assertEqual(second, "prohibited v1 dependency `redis` in b/Cargo.toml")

    def test_an_older_python_fails_this_gate_only(self):
        with mock.patch.dict(sys.modules, {"tomllib": None}):
            self.assertIn("tomllib", self.problems({"Cargo.toml": ""})[0])


class GateOutput(unittest.TestCase):
    def test_a_commands_output_is_read_as_utf_8(self):
        code = "import sys; sys.stdout.buffer.write('Łódź '.encode() + bytes([0xff]))"
        self.assertEqual(G.run([sys.executable, "-c", code]).stdout, "Łódź \ufffd")

    def test_a_problem_the_console_cannot_show_does_not_end_the_run(self):
        code = (
            f"import sys; sys.path.insert(0, {HERE!r}); import run_gates as G\n"
            "for n in range(1, 10):\n"
            "    setattr(G, f'qg00{n}', G.gate(f'QG-00{n}', 'x')(lambda: ['\\u6587']))\n"
            "sys.exit(G.main())\n"
        )
        proc = subprocess.run([sys.executable, "-c", code], capture_output=True,
                              env={**os.environ, "PYTHONIOENCODING": "cp1252"})
        self.assertEqual(proc.returncode, 1, proc.stderr)
        self.assertEqual(proc.stderr, b"")
        self.assertIn(b"RESULT: FAIL (9/9 gates failed)", proc.stdout)


class WhereGitCannotListFiles(unittest.TestCase):
    """QG-001, QG-005 and QG-006 read the file list from `git ls-files`.

    Outside a checkout git exits non-zero with nothing on stdout. Read as an
    empty list, that let all three pass having checked nothing, over a tree
    holding a credential and a prohibited dependency (onboarding finding
    C-07, reproduced on a `git archive` export of this repository).
    """

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="no-git-")
        # Stop git from finding a repository above the temporary directory.
        self.saved_ceiling = os.environ.get("GIT_CEILING_DIRECTORIES")
        os.environ["GIT_CEILING_DIRECTORIES"] = os.path.dirname(self.dir)
        self.saved_root = G.ROOT
        G.ROOT = self.dir
        os.makedirs(os.path.join(self.dir, "desktop"))
        with open(os.path.join(self.dir, "desktop", "client.ts"), "w", encoding="utf-8") as fh:
            fh.write(f'const key = "{groq_key()}";\n')
        os.makedirs(os.path.join(self.dir, "crates", "x"))
        with open(os.path.join(self.dir, "crates", "x", "Cargo.toml"), "w", encoding="utf-8") as fh:
            fh.write('[package]\nname = "x"\n\n[dependencies]\nredis = "0.1"\n')

    def tearDown(self):
        G.ROOT = self.saved_root
        if self.saved_ceiling is None:
            os.environ.pop("GIT_CEILING_DIRECTORIES", None)
        else:
            os.environ["GIT_CEILING_DIRECTORIES"] = self.saved_ceiling
        remove_tree(self.dir)

    def run_gate(self, gate):
        with redirect_stdout(io.StringIO()):
            gate()
        return G.RESULTS.pop()

    def test_this_directory_is_not_a_checkout(self):
        listed = subprocess.run(["git", "ls-files"], cwd=self.dir, capture_output=True)
        self.assertNotEqual(listed.returncode, 0)

    def test_each_gate_that_lists_files_through_git_fails(self):
        for gate, gate_id in [(G.qg001, "QG-001"), (G.qg005, "QG-005"), (G.qg006, "QG-006")]:
            with self.subTest(gate=gate_id):
                reported_id, _, problems = self.run_gate(gate)
                self.assertEqual(reported_id, gate_id)
                self.assertTrue(any("git ls-files" in p for p in problems), problems)

    def test_the_failure_says_what_to_do(self):
        _, _, problems = self.run_gate(G.qg005)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("exited", problems[0])
        self.assertIn("run the gates from a git checkout", problems[0])


class NamesGitWouldQuote(unittest.TestCase):
    """Tracked files whose names plain `git ls-files` prints C-quoted (#210).

    With git's default `core.quotepath`, `café.txt` is listed as
    `"caf\\303\\251.txt"`. Joined to the root, that path does not exist; the
    read failed, came back empty, and the file was never scanned, so a token
    in it passed QG-005 (and CI). Every case runs with the default setting
    forced on, so a machine configured with `core.quotepath=off` cannot hide
    the defect.
    """

    # The repository and helpers QG-005's own tests use, without inheriting
    # (and so re-running) those tests.
    write = Qg005.write
    track = Qg005.track
    problems = Qg005.problems
    tearDown = Qg005.tearDown

    def setUp(self):
        Qg005.setUp(self)
        subprocess.run(["git", "-C", self.repo, "config", "core.quotepath", "true"], check=True)

    def test_a_token_in_a_non_ascii_name_is_reported(self):
        self.track("café.txt", f"token = {github_classic_token()}\n")
        self.track("plain.txt", f"token = {github_classic_token()}\n")
        self.assertEqual(
            sorted(self.problems()),
            ["GitHub personal access token pattern in café.txt",
             "GitHub personal access token pattern in plain.txt"])

    def test_a_token_in_a_non_ascii_directory_is_reported(self):
        self.track("文档/notes.md", f"token: {groq_key()}\n")
        self.assertEqual(self.problems(), ["Groq API key pattern in 文档/notes.md"])

    @unittest.skipIf(os.name == "nt", "Windows file names cannot hold these characters")
    def test_names_with_quotes_tabs_backslashes_and_newlines_are_reported(self):
        for rel in ['say "hi".txt', "tab\there.txt", "back\\slash.txt", "new\nline.txt"]:
            with self.subTest(rel=rel):
                self.track(rel, f"x = '{github_classic_token()}'\n")
                self.assertEqual(
                    self.problems(), [f"GitHub personal access token pattern in {rel}"])
                subprocess.run(["git", "-C", self.repo, "rm", "-q", "--cached", "--", rel],
                               check=True)

    def test_tracked_files_lists_names_as_they_are_on_disk(self):
        self.track("café.txt", "nothing here\n")
        self.track("plain.txt", "nothing here\n")
        self.assertEqual(sorted(G.tracked_files()), ["café.txt", "plain.txt"])
        for rel in G.tracked_files():
            self.assertTrue(os.path.isfile(os.path.join(self.repo, rel)), rel)

    def test_a_tracked_file_that_cannot_be_read_fails_the_gate(self):
        # Unreadable is not clean: the gate cannot say what is in a file it
        # never read. A directory standing where git tracks a regular file is
        # the portable way to make one; git does not call it deleted.
        self.track("kept.txt", "nothing here\n")
        blob = subprocess.run(["git", "-C", self.repo, "hash-object", "-w", "--stdin"],
                              input=f"token = {github_classic_token()}\n".encode(),
                              capture_output=True, check=True).stdout.decode().strip()
        subprocess.run(["git", "-C", self.repo, "update-index", "--add", "--cacheinfo",
                        f"100644,{blob},blocked.txt"], check=True)
        os.makedirs(os.path.join(self.repo, "blocked.txt"))
        problems = self.problems()
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("cannot read tracked file blocked.txt"), problems)

    def test_a_clean_file_with_a_non_ascii_name_passes(self):
        self.track("café.txt", "nothing here\n")
        self.assertEqual(self.problems(), [])

    def test_qg001_sees_a_sidecar_with_a_non_ascii_name(self):
        # QG-001 reads the same list. A quoted name begins with `"`, so the
        # `._` prefix test missed it.
        self.track("._café.rs", b"\x00\x05\x16\x07")
        with redirect_stdout(io.StringIO()):
            G.qg001()
        gate_id, _, problems = G.RESULTS.pop()
        self.assertEqual(gate_id, "QG-001")
        self.assertIn("1 AppleDouble sidecar file(s) tracked, e.g. ._café.rs", problems)


class TrackedPathsWithoutFileContent(unittest.TestCase):
    """Tracked paths that have no regular file content to open.

    Reading every tracked path strictly (#210) must not fail on paths that
    are legitimately not regular files: a submodule (gitlink), a symlink
    (whose content in git is its link text), or a file deleted in the working
    tree and not yet staged. Anything else unreadable still fails.
    """

    write = Qg005.write
    track = Qg005.track
    problems = Qg005.problems
    tearDown = Qg005.tearDown

    def setUp(self):
        Qg005.setUp(self)

    def index(self, mode, rel, content):
        """Adds `rel` to the index with `mode`, without touching the tree."""
        blob = subprocess.run(["git", "-C", self.repo, "hash-object", "-w", "--stdin"],
                              input=content, capture_output=True, check=True)
        sha = blob.stdout.decode().strip()
        subprocess.run(["git", "-C", self.repo, "update-index", "--add", "--cacheinfo",
                        f"{mode},{sha},{rel}"], check=True)

    def link(self, rel, target, is_dir=False):
        """A tracked symlink, as git checks it out on this machine: a real
        link where it can make one, else (Windows, `core.symlinks=false`) a
        plain file holding the link text."""
        self.index("120000", rel, target.encode())
        path = os.path.join(self.repo, rel)
        try:
            os.symlink(target, path, target_is_directory=is_dir)
        except (OSError, NotImplementedError):
            with open(path, "w", encoding="utf-8", newline="") as fh:
                fh.write(target)

    def output_and_problems(self):
        out = io.StringIO()
        with redirect_stdout(out):
            G.qg005()
        gate_id, _, problems = G.RESULTS.pop()
        self.assertEqual(gate_id, "QG-005")
        return out.getvalue(), problems

    def test_a_submodule_is_not_read_as_a_file(self):
        # Initialised or not, the gitlink's path is a directory; its files
        # belong to another repository and are scanned there.
        commit = "0123456789abcdef0123456789abcdef01234567"
        subprocess.run(["git", "-C", self.repo, "update-index", "--add", "--cacheinfo",
                        f"160000,{commit},vendor/sm"], check=True)
        os.makedirs(os.path.join(self.repo, "vendor", "sm"))
        self.track("plain.txt", "nothing here\n")
        self.assertEqual(self.problems(), [])

    def test_a_file_deleted_but_not_staged_is_noted_not_failed(self):
        self.track("gone.txt", "nothing here\n")
        self.track("kept.txt", "nothing here\n")
        os.remove(os.path.join(self.repo, "gone.txt"))
        out, problems = self.output_and_problems()
        self.assertEqual(problems, [])
        self.assertIn("gone.txt", out)
        self.assertIn("deleted in the working tree", out)

    def test_deletion_does_not_hide_the_other_files(self):
        self.track("gone.txt", "nothing here\n")
        self.track("leak.txt", f"token = {github_classic_token()}\n")
        os.remove(os.path.join(self.repo, "gone.txt"))
        self.assertEqual(self.problems(), ["GitHub personal access token pattern in leak.txt"])

    def test_a_symlink_to_a_directory_passes(self):
        os.makedirs(os.path.join(self.repo, "real"))
        self.track("real/x.txt", "nothing here\n")
        self.link("alias", "real", is_dir=True)
        self.assertEqual(self.problems(), [])

    def test_a_broken_symlink_passes(self):
        self.link("dangling", "no/such/target")
        self.assertEqual(self.problems(), [])

    def test_a_symlinks_link_text_is_scanned(self):
        # The link text is the content git stores, so it is what is checked.
        self.link("home", machine_path())
        problems = self.problems()
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("machine-specific path"), problems)
        self.assertTrue(problems[0].endswith("in home"), problems)

    def test_a_symlink_is_not_followed(self):
        # The file it points at is scanned as itself; the link reports
        # nothing of its own, so the token is reported once.
        self.track("secret.txt", f"token = {github_classic_token()}\n")
        self.link("alias.txt", "secret.txt")
        self.assertEqual(self.problems(), ["GitHub personal access token pattern in secret.txt"])


if __name__ == "__main__":
    unittest.main()
