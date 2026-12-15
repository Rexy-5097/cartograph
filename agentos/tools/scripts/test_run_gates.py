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
