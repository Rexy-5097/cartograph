#!/usr/bin/env python3
"""Cartograph quality gates QG-001 … QG-009, executable.

Run from anywhere: resolves the repository root relative to this file.
Exit 0 only if every gate passes. CI runs exactly this script, so a local
`make gates` and CI cannot disagree.

Definitions: agentos/gates/. This script is Cartograph-owned (not upstream
AgentOS); it lives beside the framework tooling for discoverability.
"""

import hashlib
import json
import os
import posixpath
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))

RESULTS = []


def gate(gate_id, name):
    def deco(fn):
        def wrapper():
            try:
                problems = fn() or []
            except Exception as e:  # a crashed gate is a failed gate
                problems = [f"gate crashed: {e}"]
            RESULTS.append((gate_id, name, problems))
            status = "PASS" if not problems else "FAIL"
            print(f"[{status}] {gate_id} {name}")
            for p in problems:
                print(f"       - {p}")
        return wrapper
    return deco


def run(cmd, timeout=1200):
    # cargo writes UTF-8 whatever the console's code page. Decoded with that
    # page, a failure's output could be lost, and the gate crashed instead of
    # saying what failed.
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, encoding="utf-8",
                          errors="replace", timeout=timeout)


def read_text(path):
    """Reads a file as text, tolerating bytes that are not valid UTF-8.

    Two hazards make strict decoding wrong here. macOS on exFAT writes binary
    AppleDouble sidecars named `._name.rs`, which match source-file globs; and
    the repository legitimately contains a non-UTF-8 fixture (the parser has to
    prove it fails softly). A gate must not crash on either.
    """
    try:
        with open(path, encoding="utf-8", errors="ignore") as fh:
            return fh.read()
    except OSError:
        return ""


def is_sidecar(name):
    """macOS AppleDouble sidecar, which is never project source."""
    return os.path.basename(name).startswith("._")


def source_files(root, suffix):
    """Every real source file under `root`, sidecars excluded."""
    found = []
    for dirpath, _, files in os.walk(root):
        for name in files:
            if name.endswith(suffix) and not is_sidecar(name):
                found.append(os.path.join(dirpath, name))
    return found


def git_ls_files(*args):
    """NUL-separated records from `git ls-files -z <args>`, as bytes.

    Raises when git cannot list them, so the gate that asked fails. Outside a
    checkout git exits non-zero with nothing on stdout, and reading that as an
    empty list let QG-001, QG-005 and QG-006 pass having checked nothing.

    Always `-z`, read as bytes. Plain `git ls-files` C-quotes any name holding
    a non-ASCII byte, a double quote, a backslash, a tab or a newline
    (`café.txt` becomes `"caf\\303\\251.txt"`) under git's default
    `core.quotepath`; joined to the root, that path does not exist, so QG-005
    never read the file and a token in it passed (#210). `-z` turns quoting
    off.
    """
    r = subprocess.run(["git", "ls-files", "-z", *args], cwd=ROOT, capture_output=True,
                       timeout=1200)
    if r.returncode != 0:
        stderr = r.stderr.decode("utf-8", errors="replace")
        detail = (stderr.strip().splitlines() or ["no message"])[0]
        raise RuntimeError(
            f"`git ls-files` exited {r.returncode} ({detail}); "
            "run the gates from a git checkout"
        )
    return [rec for rec in r.stdout.split(b"\0") if rec]


def tracked_entries():
    """(mode, path) for every tracked path, repository-relative.

    The mode says what kind of content git holds: `160000` is a submodule
    (a commit of another repository), `120000` a symlink (its link text),
    anything else a file. Paths are decoded as the file system's own names
    (`os.fsdecode`), not the console's code page, so they open as listed. An
    unmerged path is listed once per stage; it is kept once.
    """
    entries = {}
    for rec in git_ls_files("-s"):
        meta, _, name = rec.partition(b"\t")
        entries.setdefault(os.fsdecode(name), meta.split(b" ", 1)[0].decode("ascii"))
    return [(mode, path) for path, mode in entries.items()]


def tracked_files():
    """The git-tracked paths, repository-relative."""
    return [path for _, path in tracked_entries()]


@gate("QG-001", "Repository integrity")
def qg001():
    problems = []
    required = [
        "Cargo.toml", "Makefile", "LICENSE", ".gitignore", ".gitattributes",
        "README.md", "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md",
        "CODE_OF_CONDUCT.md", "AGENTS.md", "AGENTOS.md", "PROJECT_RULES.md",
        "ARCHITECTURE.md", "ROADMAP.md", "CHECKPOINTS.md",
        "agentos/PROJECT_CONFIG.yaml", "agentos/artifacts/project-state.yaml",
        ".github/workflows/ci.yml", ".github/pull_request_template.md",
        ".github/CODEOWNERS",
    ]
    for f in required:
        if not os.path.exists(os.path.join(ROOT, f)):
            problems.append(f"missing {f}")
    crates = ["cartograph-core", "cartograph-graph", "cartograph-parser",
              "cartograph-resolver", "cartograph-cli", "cartograph-testkit"]
    for c in crates:
        if not os.path.exists(os.path.join(ROOT, "crates", c, "Cargo.toml")):
            problems.append(f"missing crate {c}")
    sidecars = [f for f in tracked_files() if os.path.basename(f).startswith("._")]
    if sidecars:
        problems.append(f"{len(sidecars)} AppleDouble sidecar file(s) tracked, e.g. {sidecars[0]}")
    return problems


@gate("QG-002", "Formatting")
def qg002():
    r = run(["cargo", "fmt", "--all", "--", "--check"])
    return [] if r.returncode == 0 else ["cargo fmt --check failed:\n" + (r.stdout or r.stderr)[:800]]


@gate("QG-003", "Lints (clippy -D warnings)")
def qg003():
    r = run(["cargo", "clippy", "--workspace", "--all-targets", "--all-features",
             "--", "-D", "warnings"])
    return [] if r.returncode == 0 else ["clippy failed:\n" + r.stderr[-1200:]]


@gate("QG-004", "Tests")
def qg004():
    r = run(["cargo", "test", "--workspace"])
    return [] if r.returncode == 0 else ["cargo test failed:\n" + (r.stdout + r.stderr)[-1200:]]


SECRET_PATTERNS = [
    (re.compile(r"ghp_[A-Za-z0-9]{20,}"), "GitHub personal access token"),
    (re.compile(r"github_pat_[A-Za-z0-9_]{20,}"), "GitHub fine-grained token"),
    (re.compile(r"gho_[A-Za-z0-9]{20,}"), "GitHub OAuth token"),
    # The credential Cartograph itself handles: cartograph-ask sends it (M16).
    (re.compile(r"gsk_[A-Za-z0-9]{20,}"), "Groq API key"),
    (re.compile(r"AKIA[0-9A-Z]{16}"), "AWS access key"),
    (re.compile(r"-----BEGIN (RSA|OPENSSH|EC|DSA|PGP) PRIVATE KEY"), "private key block"),
    (re.compile(r"xox[baprs]-[A-Za-z0-9-]{10,}"), "Slack token"),
]

# Machine-specific path detectors. Placeholder/example paths that documentation
# legitimately uses are allowed; a real user home or this project's real volume
# is not.
#
# A separator as text holds it: one or more backslashes (a JSON or Rust string
# doubles them), or a slash, which JSON may escape.
_SEP = r"(?:\\*/|\\+)"
# A drive letter on its own: not the end of a scheme (`http:/`) or a word
# (`GET:/`), a variable (`$X:/`), a format (`%s:/`) or a key (`{a:/`), unless a
# string's escape is what precedes it.
_DRIVE = r"(?:(?<![A-Za-z0-9_$%{,?])|(?<=\\[nrt]))[A-Za-z]"
# One folder name, spaces allowed. Characters no folder has, and those only
# code and patterns put there, end it.
_FOLDER = r"""[^\\/\s"'`<>|:*?+{}\[\]^=;,](?:[^\\/\r\n\t"'`<>|:*?+{}\[\]^=;,]*)"""
MACHINE_PATH = re.compile(
    rf"""
    # A home, as macOS and Linux name one, anywhere in the text.
      /Users/[a-z][a-z0-9_.-]+/ | /home/[a-z][a-z0-9_.-]+/
    # The same with any letters. `src/Users/Models/` and a web address such as
    # `example.org/Users/List/` are not homes, so no longer name may precede
    # it: one letter may (`/c/Users/`, `-I/Users/`), and `@fs`, under which a
    # development server serves the disk.
    | (?:(?<![A-Za-z0-9_.][A-Za-z0-9_.])(?<!\.)|(?<=@fs))
      (?: /Users\\?/(?!Shared\b)[^\W\d_][\w.-]+(?=\\?/)
        | /home\\?/[^\W\d_][\w.-]+(?=\\?/)
        | /Volumes\\?/(?=[^\W_]){_FOLDER}(?=/) )
    # A Windows home, on any drive, whether or not anything follows the name.
    # `C:\Users\` is one whatever precedes it.
    | (?:{_DRIVE}|C(?=:\\Users\\)):{_SEP}(?i:Users){_SEP}
      [^\W_](?:[^\\/\r\n"'`<>|:*?]*(?=[\\/])|(?:[\w.-]*\w)?)
    # Any other folder on a drive.
    | {_DRIVE}:{_SEP}
      (?! (?i:Users){_SEP}
        # On every Windows machine alike.
        | (?i:Windows|ProgramData|Program\ Files(?:\ \(x86\))?){_SEP}
        # `..`, or `...` standing for a folder.
        | \.+[\\/]
        # An escape in a string or a pattern (`x:\n  y`, `\d:\d\d`), not a
        # folder.
        | [nrt]\s | [dDwWsSnrt0]\\ | u[0-9a-fA-F]{{4}} | x[0-9a-fA-F]{{2}} )
      {_FOLDER}(?={_SEP})
    """,
    re.VERBOSE,
)
ALLOWED_PATH_HINTS = ("dev/", "External/", "user/", "username/", "example", "<", "you/")
# Made-up roots that the redaction and authorization tests, and the prose about
# them, are written with. Compared from the start of the path, in lower case.
PLACEHOLDER_PATHS = (
    "c:/workspace/secret",
    "c:/workspace/acme-secret",
    "c:/workspace/clients/acme-secret",
    "d:/work/repos",
)
# `C:/path/to/repo`, whatever the drive.
PATH_TO = re.compile(r"[a-z]:/path/to/")


def machine_paths(text):
    """The machine-specific paths in `text`, as written, placeholders left out."""
    found = []
    for m in MACHINE_PATH.finditer(text):
        # Normalise separators so `C:\Users\dev\` and `/home/dev/` hit the
        # same placeholder allowlist.
        frag = re.sub(r"[\\/]+", "/", m.group(0)).rstrip("/") + "/"
        rest = re.sub(r"[\\/]+", "/", text[m.start():m.start() + 80]).lower()
        if any(h in frag for h in ALLOWED_PATH_HINTS) or rest.startswith(PLACEHOLDER_PATHS):
            continue
        if PATH_TO.match(rest):
            continue
        found.append(m.group(0))
    return found


@gate("QG-005", "Security & secrets")
def qg005():
    problems = []
    # Deleted in the working tree and not yet staged: there is nothing on disk
    # to read, and git knows it. Noted, not failed, so a deletion in progress
    # does not read as an unreadable file.
    deleted = {os.fsdecode(rec) for rec in git_ls_files("-d")}
    skipped = []
    for mode, f in tracked_entries():
        base = os.path.basename(f)
        if base == ".env" or base.endswith((".pem", ".key", ".p12")) or base == "credentials.json":
            problems.append(f"credential-shaped file tracked: {f}")
        # A submodule's path holds another repository, whose files are its
        # own to scan; this repository tracks only the commit id.
        if mode == "160000":
            continue
        if f in deleted:
            skipped.append(f)
            continue
        # Every tracked file, as the definition says. An extension allowlist
        # went stale as the desktop, the docs site and the npm wrapper arrived,
        # and left 128 tracked TypeScript, JavaScript, Vue, HTML and CSS files
        # unread.
        #
        # Read strictly: `read_text` returns "" for a file it cannot open,
        # which is right for a gate probing optional files and wrong here,
        # where empty means clean. A tracked file this gate cannot read is a
        # file it has not checked, so the gate fails (#210).
        #
        # A symlink's content in git is its link text, so that is what is
        # scanned; following it would fail on a link to a directory or a
        # dangling one, and scan its target twice. Where git checked the link
        # out as a plain file (`core.symlinks=false`) the file holds the text.
        path = os.path.join(ROOT, f)
        try:
            if mode == "120000" and os.path.islink(path):
                data = os.fsencode(os.readlink(path))
            else:
                with open(path, "rb") as fh:
                    data = fh.read()
        except OSError as e:
            problems.append(f"cannot read tracked file {f}: {e.strerror or e}")
            continue
        text = data.decode("utf-8", errors="ignore")
        for pat, label in SECRET_PATTERNS:
            if pat.search(text):
                problems.append(f"{label} pattern in {f}")
        for path in machine_paths(text):
            problems.append(f"machine-specific path `{path}` in {f}")
    if skipped:
        shown = ", ".join(skipped[:5]) + (", ..." if len(skipped) > 5 else "")
        print(f"       · {len(skipped)} tracked file(s) deleted in the working tree, "
              f"not scanned: {shown}")
    return problems


PROHIBITED_DEPS = [
    "neo4j", "sqlx", "diesel", "postgres", "redis", "aws-sdk", "rusoto",
    "kafka", "rdkafka", "kube", "langchain", "qdrant", "milvus", "pinecone",
]


# Cargo still reads the underscored spellings of the last two.
DEPENDENCY_TABLES = (
    "dependencies", "dev-dependencies", "build-dependencies",
    "dev_dependencies", "build_dependencies",
)


def load_tracked_toml(filename):
    """Every tracked file of this name as parsed TOML, and a problem for each unreadable one.

    Parsed rather than matched line by line: Cargo lets one dependency be
    written as a line, a table, a dotted key or under another name, and a
    pattern sees only the spellings it was written for (#275).
    """
    try:
        # Not at the top of the file: there, an older Python would lose every
        # gate, not this one.
        import tomllib
    except ImportError:
        raise RuntimeError(
            f"reading {filename} needs `tomllib`, so Python 3.11 or newer; "
            f"this is {sys.version.split()[0]}"
        ) from None
    parsed, problems = {}, []
    for rel in tracked_files():
        path = os.path.join(ROOT, rel)
        # Deleted in the working tree: Cargo does not read it either.
        if posixpath.basename(rel) != filename or not os.path.exists(path):
            continue
        try:
            # Cargo accepts a byte order mark; `tomllib` does not.
            with open(path, encoding="utf-8-sig", newline="") as fh:
                parsed[rel] = tomllib.loads(fh.read())
        except (OSError, ValueError) as e:
            problems.append(
                f"{rel} cannot be read as TOML 1.0, so its dependencies are unchecked: {e}"
            )
    return parsed, problems


def table(parent, key):
    """The table at `key`, or an empty one."""
    value = parent.get(key)
    return value if isinstance(value, dict) else {}


def workspace_dependencies(rel, manifests):
    """What `name.workspace = true` in this manifest refers to.

    The workspace is the one `package.workspace` names, else the nearest
    enclosing one, as Cargo looks for it.
    """
    here = posixpath.dirname(rel)
    named = table(manifests[rel], "package").get("workspace")
    if isinstance(named, str):
        root = posixpath.normpath(posixpath.join(here, named, "Cargo.toml"))
        return table(table(manifests.get(root, {}), "workspace"), "dependencies")
    while True:
        workspace = manifests.get(posixpath.join(here, "Cargo.toml"), {}).get("workspace")
        if isinstance(workspace, dict):
            return table(workspace, "dependencies")
        if not here:
            return {}
        here = posixpath.dirname(here)


def dependencies(rel, manifests, offered=True):
    """Each dependency of one manifest, as `(crate, name it is used by)`.

    `offered` includes what a workspace root offers its members, which no
    member need use.
    """
    manifest = manifests[rel]
    shared = workspace_dependencies(rel, manifests)
    scopes = [manifest, *(t for t in table(manifest, "target").values() if isinstance(t, dict))]
    tables = [table(scope, kind) for scope in scopes for kind in DEPENDENCY_TABLES]
    if offered:
        tables.append(table(table(manifest, "workspace"), "dependencies"))
    found = []
    for entries in tables:
        for name, spec in entries.items():
            if isinstance(spec, dict) and spec.get("workspace") is True:
                spec = shared.get(name)
            crate = spec.get("package", name) if isinstance(spec, dict) else name
            if (crate, name) not in found:
                found.append((crate, name))
    return found


def locked_dependencies(lock):
    """`(package, names of the crates it requires)` for each lockfile entry."""
    return [
        # An entry is `name`, or `name version` where one name has several.
        (package, {entry.split()[0] for entry in package.get("dependencies", [])})
        for package in lock.get("package", [])
    ]


def cargo_tree(lock, crate):
    """`cargo tree` for what uses `crate`, over every target and feature."""
    return subprocess.run(
        ["cargo", "tree", "--locked", "--workspace", "--all-features", "--target", "all",
         "--edges", "normal,build,dev", "--invert", crate,
         "--manifest-path", os.path.join(ROOT, posixpath.dirname(lock), "Cargo.toml")],
        cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace", timeout=300,
    )


def never_built(lock, crate):
    """Whether Cargo says it locks `crate` without ever building it.

    A feature written `redis?/tls` locks redis even where nothing switches it
    on. Cargo then succeeds and prints no user. Any other answer, or none,
    leaves the crate reported.
    """
    try:
        asked = cargo_tree(lock, crate)
    except (OSError, subprocess.SubprocessError):
        return False
    return asked.returncode == 0 and not asked.stdout.strip()


def lockfile_problems(manifests):
    """Prohibited crates that other crates bring in, which no manifest shows."""
    locks, problems = load_tracked_toml("Cargo.lock")
    ours = {}
    for rel, lock in locks.items():
        packages = locked_dependencies(lock)
        for crate in sorted({p["name"] for p, _ in packages if p["name"].lower() in PROHIBITED_DEPS}):
            if never_built(rel, crate):
                print(f"       · `{crate}` is in {rel} but Cargo never builds it")
                continue
            users = sorted({f"`{p['name']}`" for p, needs in packages if crate in needs})
            by = f", required by {', '.join(users)}" if users else ""
            problems.append(f"prohibited v1 dependency `{crate}` in {rel}{by}")
        for package, needs in packages:
            if "source" not in package:  # a crate of this repository
                ours.setdefault(package["name"], []).append(needs)
    # A lockfile left behind by its manifest cannot show what a new dependency
    # brings in. A crate is in several, and only its own workspace's lists its
    # dev-dependencies, so one complete entry is enough.
    for rel, manifest in manifests.items():
        name = table(manifest, "package").get("name")
        declared = {crate for crate, _ in dependencies(rel, manifests, offered=False)} - {name}
        missing = min((declared - needs for needs in ours.get(name, [])), key=len, default=set())
        for crate in sorted(missing):
            problems.append(
                f"{rel} declares `{crate}`, which its Cargo.lock does not list: "
                "update the lockfile, or what it brings in goes unchecked"
            )
    return problems


@gate("QG-006", "Architecture compliance")
def qg006():
    manifests, problems = load_tracked_toml("Cargo.toml")
    declared = {rel: dependencies(rel, manifests) for rel in manifests}
    for rel, deps in declared.items():
        for crate, name in deps:
            if crate.lower() in PROHIBITED_DEPS:
                used_as = "" if name == crate else f" (as `{name}`)"
                problems.append(f"prohibited v1 dependency `{crate}`{used_as} in {rel}")
    problems += lockfile_problems(manifests)
    # petgraph containment: only cartograph-graph may depend on it...
    for rel, deps in declared.items():
        if rel in ("crates/cartograph-graph/Cargo.toml", "Cargo.toml"):
            continue
        if any(crate.startswith("petgraph") for crate, _ in deps):
            problems.append(f"petgraph dependency outside cartograph-graph: {rel}")
    # ...and it may not leak through cartograph-graph's public API.
    graph_src = os.path.join(ROOT, "crates", "cartograph-graph", "src")
    for path in source_files(graph_src, ".rs"):
        for i, line in enumerate(read_text(path).splitlines(), 1):
            if re.search(r"\bpub\b.*petgraph::", line) or re.search(r"pub use .*petgraph", line):
                problems.append(f"petgraph in public API: {os.path.basename(path)}:{i}")
    # dependency direction: core must not depend on any cartograph crate
    if any(crate.startswith("cartograph-") for crate, _ in declared.get("crates/cartograph-core/Cargo.toml", [])):
        problems.append("cartograph-core depends on another cartograph crate")
    return problems


def names_milestone(text, milestone):
    """Whether `text` names the milestone itself.

    A range (`M00 – M17`) names the plan's extent, not the milestone, and was
    in the changelog before M17 had any work.
    """
    text = re.sub(r"\bM\d\d\s*(?:–|-|…|\.{2,3}|to|through)\s*M\d\d\b", "", text)
    return re.search(rf"\b{re.escape(milestone)}\b", text) is not None


@gate("QG-007", "Documentation & change tracking")
def qg007():
    problems = []
    milestone = current_milestone()
    if not milestone:
        return ["cannot determine the current milestone from project-state.yaml"]
    for f in ("CHANGELOG.md", "CHECKPOINTS.md", "agentos/context/state.md"):
        path = os.path.join(ROOT, f)
        if not os.path.exists(path):
            problems.append(f"missing {f}")
            continue
        # Nothing has changed yet for a milestone not started, but the state
        # file still says which one it is.
        if current_status() == "NOT_STARTED" and f != "agentos/context/state.md":
            continue
        if not names_milestone(read_text(path), milestone):
            problems.append(f"{f} has no entry for the active milestone, {milestone}")
    return problems


# Frozen: it holds what M04 to M07 delivered, and the boundaries they set, in
# place. It does not read the active milestone and says nothing about that
# milestone's acceptance, which is the owner's decision; QG-009 checks its work.
@gate("QG-008", "Frozen M04-M07 deliverables")
def qg008():
    problems = []
    resolver_src = os.path.join(ROOT, "crates/cartograph-resolver/src")
    for required in (
        "crates/cartograph-resolver/src/matching.rs",
        "crates/cartograph-resolver/src/edge.rs",
        "crates/cartograph-resolver/tests/matching.rs",
        "crates/cartograph-resolver/tests/cross_stack.rs",
        "crates/cartograph-resolver/benches/matching.rs",
        "docs/resolver/matching.md",
        "crates/cartograph-resolver/src/symbolic.rs",
        "crates/cartograph-resolver/src/evaluator.rs",
        "crates/cartograph-resolver/src/dynamic.rs",
        "docs/resolver/dynamic-urls.md",
        "crates/cartograph-resolver/src/orm.rs",
        "crates/cartograph-resolver/tests/orm.rs",
        "crates/cartograph-resolver/tests/full_stack.rs",
        "docs/resolver/orm.md",
        # M07: the validation milestone's own artefacts. A benchmark whose
        # corpus, scope or results are missing is not a benchmark.
        "benchmarks/corpus.json",
        "benchmarks/supported-subset.json",
        "benchmarks/run_benchmark.py",
        "benchmarks/evaluate.py",
        "benchmarks/results/m07-pass1-evaluation.json",
        "benchmarks/results/m07-pass2-evaluation.json",
        "docs/benchmarks/m07-report.md",
    ):
        if not os.path.exists(os.path.join(ROOT, required)):
            problems.append(f"M04-M07 deliverable missing: {required}")

    # M08+ capability must be absent. These names would each mean a later
    # milestone had started: Git co-change, incremental invalidation, blast
    # radius, structural diff, MCP. M07 adds no product capability at all —
    # it measures the engine M06 accepted.
    forbidden = (
        "co_change",
        "git_history",
        "blast_radius",
        "structural_diff",
        "McpServer",
        "invalidate_subgraph",
    )
    for path in source_files(resolver_src, ".rs"):
        for i, line in enumerate(read_text(path).splitlines(), 1):
            code = line.split("//")[0]
            if any(sym in code for sym in forbidden):
                problems.append(f"M08+ capability in {os.path.basename(path)}:{i}")

    # M05 must never read the analysed project's environment.
    for path in source_files(resolver_src, ".rs"):
        for i, line in enumerate(read_text(path).splitlines(), 1):
            code = line.split("//")[0]
            if "env::var" in code or "std::env::" in code:
                problems.append(
                    f"resolver reads the environment in {os.path.basename(path)}:{i}; "
                    "environment values must stay symbolic"
                )

    # Edges may be produced only through the accepted-match gate.
    edge_src = read_text(os.path.join(resolver_src, "edge.rs"))
    if "is_accepted" not in edge_src and "accepted()" not in edge_src:
        problems.append("edge.rs builds edges without gating on an accepted match")

    # No future-milestone dependencies. LSP is in the frozen stack but M04 did
    # not need it: route matching joins observations, not symbols.
    #
    # `rmcp` and `tokio` left this list at M15, which is the milestone that
    # needs them: rmcp is the MCP SDK the frozen stack names for M15, and tokio
    # is the runtime it requires. The list says "not yet", so an entry leaves it
    # when its milestone arrives -- the same move `diff` made out of the CLI's
    # forbidden-subcommand list when M13 built it. The remaining eight are still
    # unbuilt.
    dep_names = {
        m.group(1)
        for line in read_text(os.path.join(ROOT, "Cargo.toml")).splitlines()
        if not line.lstrip().startswith("#")
        for m in [re.match(r'\s*"?([A-Za-z0-9_-]+)"?\s*=', line)]
        if m
    }
    for premature in ("async-lsp", "lsp-types", "redb", "gix", "notify", "regex", "url", "salsa"):
        if premature in dep_names:
            problems.append(f"future-milestone dependency `{premature}` introduced early")

    if "Analyze" in read_text(os.path.join(ROOT, "crates/cartograph-cli/src/main.rs")):
        problems.append("CLI exposes an `analyze` command before M09")

    for m in (
        "M00-foundation.md",
        "M01-typescript-extraction.md",
        "M02-python-extraction.md",
        "M03-route-normalization.md",
        "M04-cross-language-resolver.md",
    ):
        if not os.path.exists(os.path.join(ROOT, "agentos/milestones", m)):
            problems.append(f"missing milestone definition {m}")
    return problems


# Test files each milestone owns. QG-009 measures the milestone under
# development, so it needs to know which files that milestone brought. Rust
# integration tests, because the refusal ratio is read from `#[test]` bodies.
#
# `registration_problems` keeps the table true: every accepted milestone and
# the current one have an entry, every path in it exists, and once a milestone
# is no longer in progress no test file is left without one.
MILESTONE_TESTS = {
    "M00": [
        "crates/cartograph-core/src",
        "crates/cartograph-graph/tests/architecture_graph.rs",
    ],
    "M01": ["crates/cartograph-parser/tests/typescript_extraction.rs"],
    "M02": ["crates/cartograph-parser/tests/python_extraction.rs"],
    "M03": ["crates/cartograph-resolver/tests/canonicalization.rs"],
    "M04": [
        "crates/cartograph-resolver/tests/matching.rs",
        "crates/cartograph-resolver/tests/cross_stack.rs",
    ],
    "M06": [
        "crates/cartograph-resolver/tests/orm.rs",
        "crates/cartograph-resolver/tests/full_stack.rs",
    ],
    "M05": [
        "crates/cartograph-resolver/tests/symbolic.rs",
        "crates/cartograph-resolver/tests/evaluator.rs",
        "crates/cartograph-resolver/tests/dynamic_resolution.rs",
    ],
    # M07 is a validation milestone. Its regression fixtures live beside the
    # tests of the milestones whose defects they pin, so the files it owns are
    # the CLI's graph export, the resolution its remediation added and the
    # benchmark harness itself.
    "M07": [
        "crates/cartograph-cli/tests/cli.rs",
        "crates/cartograph-resolver/tests/client_trace.rs",
        "crates/cartograph-resolver/tests/imports.rs",
        "crates/cartograph-resolver/tests/routers.rs",
    ],
    # M08 measured the engine and changed none of it: its tests are the
    # calibration's own, in Python.
    "M08": [
        "benchmarks/m08/test_calibration.py",
    ],
    "M09": [
        "crates/cartograph-cli/tests/golden.rs",
        "crates/cartograph-cli/tests/schema.rs",
    ],
    "M10": [
        "crates/cartograph-resolver/tests/read_dependencies.rs",
    ],
    "M11": [
        "crates/cartograph-desktop/tests/evidence.rs",
        "crates/cartograph-desktop/tests/fixture_10k.rs",
        "crates/cartograph-desktop/tests/lifecycle.rs",
        "crates/cartograph-desktop/tests/scene.rs",
        "crates/cartograph-graph/tests/layout_contract.rs",
    ],
    "M12": [
        "crates/cartograph-cli/tests/blast_cli.rs",
        "crates/cartograph-desktop/tests/blast.rs",
        "crates/cartograph-graph/tests/blast_radius.rs",
        "crates/cartograph-pipeline/tests/blast_real.rs",
    ],
    "M13": [
        "crates/cartograph-cli/tests/diff_cli.rs",
        "crates/cartograph-core/tests/identity.rs",
        "crates/cartograph-graph/tests/stable_layout.rs",
        "crates/cartograph-graph/tests/structural_diff.rs",
        "crates/cartograph-pipeline/tests/identity_real_repository.rs",
        "crates/cartograph-pipeline/tests/identity_under_edit.rs",
        "crates/cartograph-pipeline/tests/stable_layout_real.rs",
    ],
    "M14": [
        "crates/cartograph-cli/tests/review_markdown.rs",
    ],
    "M15": [
        "crates/cartograph-mcp/tests/session.rs",
        "crates/cartograph-pipeline/tests/authorization_real.rs",
    ],
    "M16": [
        "crates/cartograph-ask/tests/citation_contract.rs",
        "crates/cartograph-ask/tests/groq_provider.rs",
        "crates/cartograph-ask/tests/groq_wire.rs",
        "crates/cartograph-ask/tests/transport_seam.rs",
        "crates/cartograph-desktop/tests/ask.rs",
        "crates/cartograph-desktop/tests/ask_wiring.rs",
        "crates/cartograph-desktop/tests/keychain.rs",
        "crates/cartograph-desktop/tests/live_groq.rs",
        "crates/cartograph-desktop/tests/optin.rs",
        "crates/cartograph-pipeline/tests/evidence_bundle_real.rs",
        "crates/cartograph-pipeline/tests/redaction.rs",
    ],
    "M17": [
        "crates/cartograph-cli/tests/ambiguity_text_cli.rs",
        "crates/cartograph-cli/tests/ambiguous_modules_cli.rs",
        "crates/cartograph-cli/tests/axios_bases_cli.rs",
        "crates/cartograph-cli/tests/axios_call_and_import_forms_cli.rs",
        "crates/cartograph-cli/tests/client_bases_cli.rs",
        "crates/cartograph-cli/tests/deep_syntax.rs",
        "crates/cartograph-cli/tests/exclude_tests.rs",
        "crates/cartograph-cli/tests/export_alias_and_js_imports_cli.rs",
        "crates/cartograph-cli/tests/fetch_identity_cli.rs",
        "crates/cartograph-cli/tests/outside_star_cli.rs",
        "crates/cartograph-cli/tests/python_calls_cli.rs",
        "crates/cartograph-cli/tests/python_route_literals_cli.rs",
        "crates/cartograph-cli/tests/request_overrides_cli.rs",
        "crates/cartograph-cli/tests/symbol_selection_cli.rs",
        "crates/cartograph-cli/tests/trace_limits.rs",
        "crates/cartograph-cli/tests/trace_summary.rs",
        "crates/cartograph-cli/tests/url_reference_forms_cli.rs",
        "crates/cartograph-core/tests/sensitive_redaction.rs",
        "crates/cartograph-desktop/tests/browser.rs",
        "crates/cartograph-desktop/tests/overview_api.rs",
        "crates/cartograph-desktop/tests/overview_cut.rs",
        "crates/cartograph-desktop/tests/overview_layout.rs",
        "crates/cartograph-desktop/tests/overview_session.rs",
        "crates/cartograph-graph/tests/aggregate.rs",
        "crates/cartograph-graph/tests/overview_layout.rs",
        "crates/cartograph-parser/tests/deep_nesting.rs",
        "crates/cartograph-parser/tests/export_aliases.rs",
        "crates/cartograph-parser/tests/fetch_identity.rs",
        "crates/cartograph-parser/tests/python_route_literals.rs",
        "crates/cartograph-parser/tests/request_overrides.rs",
        "crates/cartograph-pipeline/tests/discovery_inventory.rs",
        "crates/cartograph-pipeline/tests/flask_blueprints.rs",
        "crates/cartograph-pipeline/tests/initial_cut.rs",
        "crates/cartograph-pipeline/tests/overview_tree.rs",
        "crates/cartograph-pipeline/tests/package_and_ninja_mounts.rs",
        "crates/cartograph-pipeline/tests/path_test_rule.rs",
        "crates/cartograph-pipeline/tests/router_mounts.rs",
        "crates/cartograph-pipeline/tests/router_scopes.rs",
        "crates/cartograph-pipeline/tests/urlconf_marking.rs",
        "crates/cartograph-resolver/tests/export_alias_and_js_imports.rs",
        "crates/cartograph-resolver/tests/handlers.rs",
        "crates/cartograph-resolver/tests/orm_base_identity.rs",
        "crates/cartograph-resolver/tests/orm_model_base_identity.rs",
        "crates/cartograph-resolver/tests/python_calls.rs",
        "crates/cartograph-resolver/tests/shadowed_url_constants.rs",
        "crates/cartograph-resolver/tests/url_reference_forms.rs",
        "crates/cartograph-resolver/tests/urlconf.rs",
    ],
}

# Milestones whose logic can silently produce wrong output, so synthetic
# fixtures alone are not evidence.
HIGH_RISK = {"M04", "M05", "M06", "M07", "M08", "M10", "M12", "M13"}

# An assertion is "negative" when it asserts a refusal. Matched against
# assertion bodies rather than test names, so a reassuring name cannot pass.
REFUSAL_MARKERS = (
    "NoMatch",
    "Ambiguous",
    "Unsupported",
    "is_none()",
    "is_empty()",
    "edges, 0",
    "edge_count(), 0",
    "assert!(!",
    "is_err()",
    "NotApplicable",
    "Methods::Unknown",
    "must not",
    "never",
    "not guessed",
    "no edge",
)


def current_milestone():
    """The milestone under development, from the project state artifact."""
    state = read_text(os.path.join(ROOT, "agentos/artifacts/project-state.yaml"))
    m = re.search(r"^current_milestone:\s*(\S+)", state, re.M)
    return m.group(1) if m else None


def current_status():
    """The status of `current_milestone`, from the project state artifact."""
    state = read_text(os.path.join(ROOT, "agentos/artifacts/project-state.yaml"))
    m = re.search(r"^status:\s*([A-Za-z_]+)", state, re.M)
    return m.group(1) if m else None


def accepted_milestones():
    """The milestones the project state artifact records as accepted."""
    state = read_text(os.path.join(ROOT, "agentos/artifacts/project-state.yaml"))
    return re.findall(r"^  (M\d\d):\s*\n    status:\s*ACCEPTED\b", state, re.M)


def unregistered_tests():
    """Rust integration-test files that MILESTONE_TESTS gives to no milestone."""
    registered = {entry for entries in MILESTONE_TESTS.values() for entry in entries}
    crates = os.path.join(ROOT, "crates")
    found = []
    for crate in sorted(os.listdir(crates)) if os.path.isdir(crates) else []:
        tests = os.path.join(crates, crate, "tests")
        for name in sorted(os.listdir(tests)) if os.path.isdir(tests) else []:
            path = f"crates/{crate}/tests/{name}"
            if name.endswith(".rs") and not is_sidecar(name) and path not in registered:
                found.append(path)
    return found


def shortened(paths):
    return ", ".join(paths[:5]) + (", ..." if len(paths) > 5 else "")


def registration_problems(milestone, status, unregistered):
    """Where MILESTONE_TESTS no longer describes the tree."""
    problems = []
    for owner, entries in sorted(MILESTONE_TESTS.items()):
        missing = [e for e in entries if not os.path.exists(os.path.join(ROOT, e))]
        if missing:
            problems.append(f"{owner} declares test files that do not exist: {shortened(missing)}")
    for owner in accepted_milestones():
        if owner != milestone and owner not in MILESTONE_TESTS:
            problems.append(f"{owner} is accepted but has no test files in MILESTONE_TESTS")
    if milestone not in MILESTONE_TESTS:
        problems.append(f"{milestone} is {status or 'the current milestone'} but has no test files in MILESTONE_TESTS")
    # While a milestone is in progress a new file is its own, and is counted as
    # such. Afterwards nothing says whose it is.
    if unregistered and status != "IN_PROGRESS":
        problems.append(
            f"{len(unregistered)} test file(s) belong to no milestone in MILESTONE_TESTS: "
            f"{shortened(unregistered)}"
        )
    return problems


def milestone_test_sources(milestone):
    """(path, text) for every test file the milestone owns."""
    out = []
    for entry in MILESTONE_TESTS.get(milestone, []):
        full = os.path.join(ROOT, entry)
        if os.path.isdir(full):
            out += [(p, read_text(p)) for p in source_files(full, ".rs")]
        elif os.path.exists(full):
            out.append((full, read_text(full)))
    return out


def split_tests(text):
    """Splits a Rust test file into per-test bodies."""
    bodies = []
    for chunk in text.split("#[test]")[1:]:
        # A test body ends where the next attribute or a top-level `}` does.
        end = chunk.find("\n}\n")
        bodies.append(chunk if end == -1 else chunk[: end + 2])
    return bodies


def checkpoint_entry(milestone):
    """The CHECKPOINTS.md section for one milestone."""
    text = read_text(os.path.join(ROOT, "CHECKPOINTS.md"))
    m = re.search(rf"^## {milestone} — .*?(?=^## |\Z)", text, re.M | re.S)
    return m.group(0) if m else ""


def benchmark_problems():
    """Checks the real-repository benchmark artifacts, when a milestone has them.

    A benchmark is only evidence if its parts agree with each other. These
    checks are the ones an outside reader would run before believing a number:
    that the corpus is pinned, that scope was declared rather than fitted, that
    ground truth records refusals and not only successes, and that the results
    on disk describe the corpus and ground truth now in the tree.

    Runs whenever benchmarks/corpus.json exists, so it keeps applying after the
    milestone that introduced it.
    """
    corpus_path = os.path.join(ROOT, "benchmarks/corpus.json")
    if not os.path.exists(corpus_path):
        return []

    problems = []
    try:
        corpus = json.loads(read_text(corpus_path))
        subset = json.loads(read_text(os.path.join(ROOT, "benchmarks/supported-subset.json")))
    except (json.JSONDecodeError, OSError) as exc:
        return [f"benchmark artifacts are not readable: {exc}"]

    repositories = corpus.get("repositories", [])
    if len(repositories) < 7:
        problems.append(
            f"the corpus declares {len(repositories)} repositories; M07 requires at least 7"
        )
    for entry in repositories:
        if not re.fullmatch(r"[0-9a-f]{40}", entry.get("commit", "")):
            problems.append(f"corpus entry {entry.get('name')} is not pinned to an exact commit")

    # Scope has to be declared, and the gaps predicted in advance have to still
    # be there — deleting one after a pass is how a miss becomes "out of scope".
    for section in ("in_scope", "out_of_scope", "safe_refusal", "known_implementation_gaps"):
        if not subset.get(section):
            problems.append(f"supported-subset.json has no {section} section")
    if len(subset.get("known_implementation_gaps", {}).get("entries", [])) < 1:
        problems.append("supported-subset.json predicts no implementation gaps")

    # Ground truth exists for every corpus entry, was reviewed, and was not
    # authored from the analyser's own output.
    for entry in repositories:
        name = entry.get("name")
        path = os.path.join(ROOT, f"benchmarks/ground-truth/{name}.json")
        if not os.path.exists(path):
            problems.append(f"no ground truth for corpus entry {name}")
            continue
        gt = json.loads(read_text(path))
        if gt.get("commit") != entry.get("commit"):
            problems.append(f"ground truth for {name} names a different commit than the corpus")
        if gt.get("verification", {}).get("cartograph_output_consulted") is not False:
            problems.append(f"ground truth for {name} does not assert independence from output")
        records = gt.get("route_declarations", []) + gt.get("orm_declarations", [])
        if not any(r.get("classification") in ("UNSUPPORTED", "SAFE_REFUSAL") for r in records):
            problems.append(
                f"ground truth for {name} records no refusal and no unsupported case; "
                "a corpus entry that only contains what works is not evidence"
            )

    # Results describe the corpus that is in the tree, not an earlier one.
    for pass_number in (1, 2):
        path = os.path.join(ROOT, f"benchmarks/results/m07-pass{pass_number}-evaluation.json")
        if not os.path.exists(path):
            problems.append(f"no evaluation recorded for pass {pass_number}")
            continue
        result = json.loads(read_text(path))
        if result.get("corpus_sha256") != sha256_of(corpus_path):
            problems.append(
                f"pass {pass_number} results were produced against a different corpus "
                "than the one committed"
            )
        # All ten, each with something to read. Presence is all this asserts:
        # what each check found is read from its evidence by
        # benchmarks/adversarial_outcomes.py, because these files predate the
        # scorer recording outcomes and their `detected` field is always true.
        checks = result.get("adversarial_checks") or []
        attacks = sorted(c.get("attack") for c in checks if isinstance(c.get("attack"), int))
        if attacks != list(range(1, 11)):
            problems.append(
                f"pass {pass_number} results do not record the ten adversarial checks "
                f"(found {attacks})"
            )
        elif any(not c.get("status") and not c.get("detail") for c in checks):
            problems.append(f"pass {pass_number} records an adversarial check with no evidence")
        # Deleting a ground-truth record shrinks both sides of the recall
        # ratio, so the denominator check alone cannot see it — that attack
        # was the one this suite initially missed. Binding the results to the
        # digest of the ground truth they were computed from closes it: an
        # edited record forces a re-evaluation, which is the point.
        for name, recorded in (result.get("ground_truth_sha256") or {}).items():
            path = os.path.join(ROOT, f"benchmarks/ground-truth/{name}.json")
            if not os.path.exists(path):
                problems.append(f"pass {pass_number} scored {name}, whose ground truth is gone")
            elif sha256_of(path) != recorded:
                problems.append(
                    f"pass {pass_number} was scored against a different version of "
                    f"{name}'s ground truth than the one committed"
                )
        # The recall denominator must equal the in-scope record count, which is
        # what stops a denominator being trimmed after the fact.
        for name, repo in result.get("repositories", {}).items():
            if repo.get("status") != "OK":
                continue
            gt = json.loads(read_text(os.path.join(ROOT, f"benchmarks/ground-truth/{name}.json")))
            declared = sum(
                1 for r in gt["route_declarations"] if r["classification"] == "IN_SCOPE"
            )
            scored = repo["routes"]["metrics"]["recall_denominator"]
            if declared != scored:
                problems.append(
                    f"pass {pass_number} {name}: recall denominator {scored} does not "
                    f"match {declared} in-scope ground-truth records"
                )
    return problems


def calibration_problems():
    """Checks the M08 calibration artefacts, when a milestone has them.

    Runs whenever benchmarks/m08/results/dataset.json exists, so it keeps
    applying after the milestone that introduced it. The substance lives in
    benchmarks/m08/verify_integrity.py; this gate refuses to let a result be
    committed whose own integrity checks do not pass.
    """
    dataset = os.path.join(ROOT, "benchmarks/m08/results/dataset.json")
    if not os.path.exists(dataset):
        return []

    problems = []
    try:
        data = json.loads(read_text(dataset))
    except json.JSONDecodeError as exc:
        return [f"the M08 dataset is not readable: {exc}"]

    if not data.get("records"):
        problems.append("the M08 dataset holds no labelled records")
    if not data.get("records_sha256"):
        problems.append("the M08 dataset is not bound to a digest of its own records")

    labels = {r.get("label") for r in data.get("records", [])}
    if "UNVERIFIABLE" not in labels:
        problems.append(
            "the M08 dataset records no unverifiable observations; a dataset "
            "containing only what could be checked scores itself on the easy "
            "half of its own corpus"
        )

    # Every calibration must be bound to the dataset it was computed from, and
    # must not report an accuracy for a group it never verified.
    for name in ("calibration-development", "calibration-holdout"):
        path = os.path.join(ROOT, f"benchmarks/m08/results/{name}.json")
        if not os.path.exists(path):
            problems.append(f"no M08 {name} result recorded")
            continue
        cal = json.loads(read_text(path))
        if cal.get("bound_to") != data.get("bound_to"):
            problems.append(f"{name} was computed against different inputs than the dataset")
        for value, entry in cal.get("by_confidence_value", {}).items():
            if entry.get("verified") == 0 and entry.get("observed_accuracy") is not None:
                problems.append(
                    f"{name} reports an accuracy at confidence {value} with no verified observations"
                )
            if 0 < entry.get("verified", 0) < cal.get("weak_sample_threshold", 30) \
                    and entry.get("sample_adequate"):
                problems.append(
                    f"{name} presents {entry['verified']} observations at confidence "
                    f"{value} as an adequate sample"
                )

    integrity = os.path.join(ROOT, "benchmarks/m08/results/integrity.json")
    if not os.path.exists(integrity):
        problems.append("no M08 integrity result recorded")
    else:
        failed = [c["check"] for c in json.loads(read_text(integrity)).get("checks", [])
                  if not c.get("passed")]
        if failed:
            problems.append(f"M08 integrity checks failing: {', '.join(failed[:3])}")
    return problems


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


@gate("QG-009", "Continuous verification")
def qg009():
    problems = []
    milestone = current_milestone()
    if not milestone:
        return ["cannot determine the current milestone from project-state.yaml"]

    status = current_status()
    sources = milestone_test_sources(milestone)
    entry = checkpoint_entry(milestone)
    unregistered = unregistered_tests()
    problems += benchmark_problems()
    problems += calibration_problems()

    if not status:
        problems.append(f"project-state.yaml gives no status for {milestone}")

    # A milestone that has been unlocked but not started has no registered
    # tests, no checkpoint entry and no test file of its own. Demanding
    # verification findings from work that does not exist is the paperwork this
    # protocol exists to avoid (see
    # docs/development/continuous-verification.md, "Proportionality").
    #
    # Only the state file saying NOT_STARTED ends the gate here. An absent
    # registration is not evidence that nothing was done: read that way, it let
    # M17 through with merged work and nothing checked.
    if status == "NOT_STARTED" and milestone not in MILESTONE_TESTS \
            and not entry and not unregistered:
        print(f"       · {milestone} not yet started (no registered tests, no checkpoint entry)")
        return problems

    problems += registration_problems(milestone, status, unregistered)
    if status == "IN_PROGRESS" and unregistered:
        print(f"       · {len(unregistered)} test file(s) in no milestone yet, counted as "
              f"{milestone}'s; register them before it is accepted: {shortened(unregistered)}")
        sources += [(p, read_text(os.path.join(ROOT, p))) for p in unregistered]

    # 1 + 2. The milestone has tests, and enough of them assert refusals.
    bodies = [b for _, text in sources for b in split_tests(text)]
    if sources and not bodies:
        problems.append(f"{milestone} has test files but no tests in them")
    if bodies:
        negative = sum(
            1 for b in bodies if any(marker in b for marker in REFUSAL_MARKERS)
        )
        minimum = max(1, len(bodies) // 4)
        if negative < minimum:
            problems.append(
                f"{milestone}: only {negative} of {len(bodies)} tests assert a refusal; "
                f"at least {minimum} required (a feature that never refuses is the failure mode)"
            )

    # 3. Standing invariants, for the subsystems that exist.
    all_tests = "\n".join(
        read_text(p)
        for d in ("crates/cartograph-resolver/tests", "crates/cartograph-parser/tests")
        for p in source_files(os.path.join(ROOT, d), ".rs")
    )
    if os.path.exists(os.path.join(ROOT, "crates/cartograph-resolver/src/edge.rs")):
        invariants = {
            "ambiguity produces no accepted edge": ("Ambiguous", "accepted().is_none()"),
            "an unknown method never becomes GET": ("never_read_as_get", "defaulting"),
            "accepted edges carry evidence": ("evidence()", "Evidence"),
        }
        for name, markers in invariants.items():
            if not any(m in all_tests for m in markers):
                problems.append(f"no test covers the invariant: {name}")

    if not entry and status == "IN_PROGRESS":
        # The entry is written when the owner accepts the milestone, so what is
        # read from it cannot be checked yet. Said, so this is not a silent pass.
        due = "its CHECKPOINTS.md entry and verification findings"
        if milestone in HIGH_RISK:
            due += ", with real-repository validation"
        print(f"       · {milestone} is in progress; not checked, due at acceptance: {due}")
    elif not entry:
        problems.append(f"CHECKPOINTS.md has no entry for {milestone}")
    else:
        # 4. High-risk milestones show real-repository validation.
        if milestone in HIGH_RISK:
            has_corpus = re.search(
                r"(flask|django|fastapi|swr|zustand|repositor)", entry, re.I
            )
            if not has_corpus:
                problems.append(
                    f"{milestone} is high-risk but its checkpoint records no "
                    "real-repository validation"
                )
        # 5 + 6. Verification findings, with substance.
        m = re.search(r"### Verification findings(.*?)(?=^### |\Z)", entry, re.M | re.S)
        if not m:
            problems.append(
                f"{milestone} checkpoint has no '### Verification findings' section"
            )
        else:
            findings = m.group(1).strip()
            if len(findings) < 120:
                problems.append(
                    f"{milestone} verification findings are too thin to be evidence "
                    "(state what was tested, not just an outcome)"
                )
            if re.fullmatch(r"(?i)none\.?", findings):
                problems.append(
                    f"{milestone} verification findings say only 'none'; "
                    "state what was run to establish that"
                )
    return problems


def main():
    # A console whose code page lacks a character of a file name or of cargo's
    # output shows a mark for it, rather than ending the run.
    sys.stdout.reconfigure(errors="replace")
    print(f"Cartograph quality gates — root: {ROOT}\n")
    for fn in [qg001, qg002, qg003, qg004, qg005, qg006, qg007, qg008, qg009]:
        fn()
    failed = [(g, n) for g, n, p in RESULTS if p]
    print()
    if failed:
        print(f"RESULT: FAIL ({len(failed)}/{len(RESULTS)} gates failed)")
        return 1
    print(f"RESULT: PASS ({len(RESULTS)}/{len(RESULTS)} gates)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
