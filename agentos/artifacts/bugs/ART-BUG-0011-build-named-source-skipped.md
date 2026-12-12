---
id: ART-BUG-0011
title: "BUG-0011 Source directories named like build output were skipped without a word"
version: 1.3
status: in-review
owner: qa-reviewer
created: 2026-12-09
modified: 2026-12-10
related_adr: None
related_standard: standards/testing.md
related_checklist: QG-007
related_workflow: bug_fix.md
related_agent: qa-reviewer
---

# Bug Report: BUG-0011

Upstream issue: Rexy-5097/cartograph#123.

## Description

Discovery (`crates/cartograph-pipeline/src/discovery.rs`) skipped every
directory named `build`, `dist`, `coverage` or `target`, at any depth, as build
output. The name alone is not proof: real source packages carry those names.
Nothing reported the skip, so a summary of an incomplete analysis read like a
complete one.

## Steps to Reproduce

```text
app/build/__init__.py
app/build/models.py      # class Build(models.Model): ...
web/src/main.ts
```

`cartograph --json .` read one file, `web/src/main.ts`, and said nothing about
`app/build/`.

## Observed vs Expected Behavior

| | Observed | Expected |
|---|---|---|
| `app/build/` holding `__init__.py` | skipped | analysed |
| `pages/build/` holding `.tsx` files | skipped | analysed |
| `web/dist/` holding `.js` and `.d.ts` from `tsc` | skipped | skipped, and reported |
| `build/` holding loose `.py` files from mypyc or protoc | skipped | skipped, and reported |
| `build/` holding a function staged with `pip install -t`, `__init__.py` included | skipped | skipped, and reported |
| `build/lib/app/__init__.py` from setuptools | skipped | skipped, and reported |
| `build/` holding a `cp -r` copy of a package, `__init__.py` included, no `*.dist-info` | skipped | read (a known limit), and named |
| `cdk.out/asset.<hash>/`, AWS CDK's copy of a Lambda function | read | skipped |
| what was skipped | not reported | named in the summary and in `--json` |
| which build-named directories were read | not reported | named in the summary and in `--json` |

## Diagnostics

- **Affected File(s):** `crates/cartograph-pipeline/src/discovery.rs`
  (`skip`, `holds_source`, `describe_skipped`, `describe_read`,
  `no_sources_hint`, `SKIP_RULE`, `RULE_NAMES`, `walk`),
  `crates/cartograph-pipeline/src/pipeline.rs` (`Repository`, `Analysis`),
  `crates/cartograph-pipeline/src/incremental.rs` (the test walker
  `copy_sources`), `crates/cartograph-cli/src/` (`summary_cmd.rs`,
  `diff_cmd.rs` with `code`, `trace_cmd.rs`, `blast_cmd.rs`,
  `parse_cmd.rs`, `json.rs`),
  `docs/architecture/cartograph-output-1.3.schema.json`,
  `experiment/tui/src/files.js` and `render.js`.
- **Environment details:** Windows 11, Rust 1.97.1, Node 24.13, upstream
  `main` `cf354d5`.
- **Severity:** Critical. Silent: whole source packages were dropped and the
  summary still read `every file parsed cleanly`, so an incomplete graph was
  presented as complete. `blast` on a model the dropped app uses omitted every
  dependent in it.

Found on 2026-12-09 evaluating `inventree/InvenTree@d96174c`, which Cartograph
had never been run on. The rule dropped 36 source files:

- the manufacturing app, `src/backend/InvenTree/build/`: 27 Python files,
  including the models `Build`, `BuildLine` and `BuildItem` and the app's API;
- 9 frontend files under `src/frontend/src/pages/build/` and
  `src/frontend/src/tables/build/`, including two HTTP call sites.

11 of the 27 Python files are the app's migrations, which discovery skips in
every app by design. The fix brings back the other 25 of the 36: 16 Python
files and the 9 frontend files.

## Fix

Three rounds of independent review shaped the rule, and a fourth what is
reported about it. The first fix counted a directory as source when any
non-declaration source file sat directly in it, unless a pip install record
sat beside it. Review found it too loose, because a staged copy of loose `.py`
files was read in full, and too narrow, because a setuptools project whose own
`.egg-info` sat beside its `setup.py` was skipped. The second fix required
`__init__.py` and dropped the install-record check, on the claim that staging
tools write no `__init__.py`. That claim was false: copying a package copies
its `__init__.py`, so a function staged for deployment (`cp -r src/* build/`,
then `pip install -r requirements.txt -t build/`) was read, and its duplicates
erased both of a fixture's correct edges. The rule now is:

- The skip list is split.
  - **Always skipped**, whatever they hold, and never reported: hidden
    directories, `node_modules`, `__pycache__`, `site-packages`, `venv`,
    `.venv`, `migrations` and `cdk.out`.
  - **Build-output names** (`build`, `dist`, `coverage`, `target`, matched
    exactly): read only when `__init__.py`, or a TypeScript file that is not a
    declaration and has no compiled JavaScript of the same name beside it,
    sits directly inside it, and no pip `*.dist-info` directory does
    (`holds_source`):
    - `__init__.py` makes the directory a regular Python package, as
      InvenTree's `build` app and Sentry's `sentry.build` are. Loose `.py`
      files are not enough: mypyc's `build/setup.py` and protoc's `*_pb2.py`
      are loose files in output. Nor is `__init__.pyi`, a package's stub.
    - A `.ts`, `.tsx`, `.mts` or `.cts` file (case-insensitive) counts when it
      is not a declaration (`.d.ts`, `.d.mts`, `.d.cts`, TypeScript 5's
      `styles.d.css.ts`) and no `.js`, `.mjs`, `.cjs` or `.jsx` of the same
      name sits beside it, compared in ASCII case.
    - A `*.dist-info` directory, the record `pip install -t` leaves beside
      each package it installs, makes the directory output even when it holds
      `__init__.py`. A project's own package never holds one. `.egg-info` does
      not count, so the first review's setuptools cases stay read.
  - Only the directory itself is examined: setuptools copies a whole package,
    `__init__.py` included, a level down into `build/lib/`, and tsc mirrors
    `src/` into `dist/`.
- `discover` returns `Sources { root, files, skipped, read_build_named }`,
  every list sorted in byte order by `Sources::sort`. `skipped` lists every
  directory the second rule skipped, and `read_build_named` every build-named
  directory it read, both repository-relative.
- `Repository` gains `skipped_directories` and
  `read_build_named_directories`. Every `--json` document that describes a
  repository (every success document) carries both, and the 1.3 schema
  requires both in its `repository` object. The `diff` result gains
  `skipped: { before, after }`, the two trees' skipped lists, because its
  envelope describes only the after tree. An error document has no
  `repository` and no `result`, so it carries none of them. The JSON contract
  moves to 1.3 (`docs/architecture/cartograph-output-1.3.schema.json`): it
  adds these fields and changes no 1.2 field.
- One wording for every place that names them. `discovery::SKIP_RULE` states
  the rule once, and `describe_skipped` gives "N directories named build,
  dist, coverage or target not analysed: <up to five paths>, and N more;
  <SKIP_RULE>". It states the test, not a conclusion about the directory, so
  it stays true for a directory whose source sits in subdirectories and for
  one that could not be listed. The schema states the same sentence, and
  tests hold the schema and the terminal interface to it word for word.
  - The summary prints it on a `skipped` line, and its diagnostics line now
    reads `every analysed file parsed cleanly`.
  - The summary prints the directories read on a `read as source` line
    (`describe_read`), in the same form with "analysed" for "not analysed"
    and the same rule after it. The rule reads what a directory holds, not
    how it was made, so a stale copy of the project's source in `build/` is
    read; this line, and `repository.read_build_named_directories`, are where
    it shows. Nothing else names the directories read.
  - `trace` and `blast` print the skipped line at the end of their text, and
    append it to their symbol-not-found hint in text and in the JSON error
    document, whose shape is unchanged.
  - When nothing is left to analyse, the `no-supported-sources` hint names
    the skipped directories (`discovery::no_sources_hint`), for the summary,
    every graph command and `parse`.
  - `diff`'s text and Markdown forms print the skipped line for each tree that
    skipped anything, and warn about a directory one tree skipped and the
    other read. The relationships below such a directory appear as added or
    removed although no code changed. "Read" is checked against the other
    tree's files, which `Analysis` now carries: a directory present in one
    tree only, or under a directory the other tree skipped, was read in
    neither and gets no label. The warning names five and counts the rest.
  - Markdown puts every path, and the rule's `__init__.py` and `*.dist-info`
    (`RULE_NAMES`), in a code span, so the rule does not render
    `__init__.py` as bold "init.py". `diff_cmd::code` makes each fence one
    backtick longer than the longest run of backticks in the path, and pads a
    path that starts or ends with a backtick with a space on each side, so no
    path can close its span early. After the fourth review (one reviewer, no
    critical or major findings), C0 control characters and DEL are shown as
    their Unicode control pictures, as #118's `code_span` does, so a line
    break in a directory name cannot end the blockquote and write Markdown
    (`control_characters_in_a_path_are_shown_not_obeyed`).
- `discovery::skip` is public. The incremental engine's test walker
  (`copy_sources`) calls it on the original tree instead of keeping its own
  list, and copies files by `SourceLanguage::from_path`, so a `Models.PY`
  discovery reads is copied too.
- The comment in `walk` says which unlistable directories fail the walk: any
  but an always-skipped one, which is never entered, and a build-named one,
  which `holds_source` cannot list and so counts as holding no source.
- The terminal interface's folder scan (`experiment/tui/src/files.js`) mirrors
  `holds_source`, the `.dist-info` signal and ASCII-only case folding
  included. It exports its two name sets, and its check compares them with
  `discovery.rs`'s lists both ways. Its summary screen leads the "not read:"
  row with the paths, so a name shows at 80 columns.

### Round 4

The third independent review looked through four lenses, and a separate
verifier checked each finding. Eleven were confirmed and one refuted. This
round changed:

- **A stale copy in `build/` can now be seen (A1, D1, major).** A `cp -r`
  copy of a package into `build/`, with its dependencies left to a Lambda
  layer or a container image and so no `*.dist-info`, meets the rule and is
  read. A stale copy then gives confident edges into the copy: in the
  reviewers' fixtures a call to a route deleted from `src/` matched the
  copy's route where the baseline reported no match. The rule is unchanged.
  Discovery now returns the build-named directories it read, the summary
  names them on a `read as source` line, and the `--json` documents carry
  them. The known limits say what a stale copy does.
- **`cdk.out` is always skipped (A2, minor, pre-existing).** `cdk synth`
  copies each Lambda function's code into `cdk.out/asset.<hash>/`, and
  reading that copy made the real routes ambiguous. The terminal interface
  skips it too.
- **The unlistable case is described and tested (A3, C5, minor and nit).**
  `walk`'s comment no longer says that an unlistable subdirectory anywhere
  fails the walk. `an_unlistable_build_named_directory_is_skipped_and_reported`
  pins both sides.
- **Markdown keeps the rule's file names in code spans (B1, C1, D3, minor).**
- **`code` keeps a path in one code span whatever backticks it holds (B4, C6,
  D4, nit and minor).** A directory name holding a run of two backticks
  closed the old fixed two-backtick fence, and a Markdown link written after
  that run became a real link in the pull-request comment.
- **The 1.3 claims say which documents carry the new fields (B3, C2, minor).**
  `json-schema.md`, the CHANGELOG and this record said every 1.3 document
  carries them; an error document carries neither list, and only `diff`
  carries `result.skipped`.
- **The known limits name every client that shows neither list (B2, C3,
  minor).** They named only the MCP server's `map` and `diff` answers.
- **The terminal interface's check compares the name sets both ways (C4,
  minor).** A name dropped from `discovery.rs`'s list while the scan kept it
  passed before.
- **A test name and a citation are corrected (C7, C8, nits).**
  `a_directory_under_one_the_other_tree_skipped_is_not_named` is now
  `a_directory_under_one_the_other_tree_skipped_gets_no_label`. This record
  cited ADR-0015 as the desktop report's contract; ADR-0015 is the layout
  contract, and the report is experimental under the proposed ADR-0024.
- **Three clauses are pinned on both sides (D5, minor):** a build-named
  directory holding only `__init__.pyi` (skipped), `app/Build/` (read: the
  names match exactly), and `web/dist/App.tsx` with no twin (read, and
  counted as TypeScript by the terminal interface).
- D2 was refuted. A build-named directory one tree reads and the other does
  not have was skipped in neither tree, so `diff` gives it no note; the
  contract limits the warning to a directory a tree skipped. That `diff`
  does not name the directories read is listed below as a known limit.

## Verification Test

- **Regression Test Path:** `crates/cartograph-pipeline/src/discovery.rs`
  (unit tests), `crates/cartograph-pipeline/src/incremental.rs`
  (`real_repository::the_copy_holds_what_discovery_reads_in_the_original`),
  `crates/cartograph-cli/src/diff_cmd.rs` (unit tests),
  `crates/cartograph-cli/tests/cli.rs`, `diff_cli.rs` and `schema.rs`, and
  the terminal interface's `experiment/tui/test/files.js` and `summary.js`.
- **Test Command:** `cargo test --workspace`, then `node
  experiment/tui/test/files.js` and `node experiment/tui/test/summary.js`.
  The terminal interface's two checks are scripts run by hand: no CI job runs
  them.

In `crates/cartograph-pipeline/src/discovery.rs`:

- `a_directory_named_like_build_output_that_holds_source_is_analysed`
  (packages, `.tsx`, a `.tsx` alone in `web/dist/`, mixed-case `.MTS` and
  `.CTS`, and the list of directories read)
- `build_output_holding_no_source_is_skipped_and_reported` (JavaScript beside
  every declaration form, setuptools' `build/lib/`)
- `loose_python_files_in_build_output_are_not_a_package` (a loose handler
  beside `pip install -t` packages, a staged service, mypyc's `setup.py`, a
  stub alone, `__init__.pyi` alone)
- `typescript_beside_its_compiled_twin_is_output` (`.js`, `.jsx`, `.mjs` and
  `.cjs` twins, the name and the extension each in another ASCII case)
- `a_directory_pip_installed_into_is_output_even_with_init` (the staged
  function, and a `.DIST-INFO` in upper case)
- `an_egg_info_or_a_file_named_like_a_record_does_not_make_output` (also a
  directory named only `.dist-info`)
- `an_output_name_is_matched_exactly` (`app/Build/` and `lib/DIST/` are read
  and not reported)
- `the_directory_lists_are_sorted`, through the file system, and
  `sources_sort_into_byte_order`, which does not depend on it
- `dependency_and_generated_trees_are_skipped_without_a_report` (control, a
  `cdk.out` copy of a function included)
- `skip_names_each_reason`, checked against what `discover` did
- `declarations_are_recognised_in_every_form`
- `the_skipped_line_names_five_and_counts_the_rest` (0, 1, 2, 5 and 6
  entries, and the Markdown form, the rule's file names in code spans),
  `the_read_line_names_five_and_counts_the_rest` and
  `the_stated_rule_names_every_clause`
- `the_no_sources_hint_names_skipped_directories_only_when_there_are_some`
- `an_unlistable_build_named_directory_is_skipped_and_reported`: a
  build-named directory with mode `0o000` is skipped and reported and the
  walk succeeds, and an ordinary one fails the walk. It is `#[cfg(unix)]`, so
  it runs only on Unix, and it returns early when the mode does not deny
  listing, as for root. CI runs it: the `fmt · clippy · test` job in
  `.github/workflows/ci.yml` runs `cargo test --workspace` on
  `ubuntu-latest`. On the Windows machine this round was built on it was
  compiled and linted through a temporary stand-in for `PermissionsExt`, not
  run.

In `crates/cartograph-pipeline/src/incremental.rs`:

- `the_copy_holds_what_discovery_reads_in_the_original`: `copy_sources`
  copies exactly the files `discover` reads, a `.PY` extension, a package
  named `build`, a `.dist-info`-marked `build` and an always-skipped tree
  included.

In `crates/cartograph-cli/src/diff_cmd.rs`:

- `a_path_without_backticks_gets_one_backtick`,
  `a_path_holding_backticks_stays_in_one_code_span` (one backtick, a run of
  two, a run of three, and the reviewers' link) and
  `a_backtick_at_either_end_is_padded`.

In `crates/cartograph-cli/tests/`:

- `cli.rs` `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`:
  the summary's `skipped` and `read as source` lines and `every analysed file
  parsed cleanly`, and the same two lists from the summary, `parse`,
  `normalize` and `match`.
- `cli.rs` `an_analysis_with_nothing_left_to_read_names_what_was_skipped`.
- `cli.rs` `a_function_staged_with_pip_install_target_is_skipped_and_its_edges_stay`:
  the reviewers' fixture (a FastAPI app and its SQLAlchemy model in `src/`, a
  TypeScript caller, and `build/` holding `__init__.py`, copies of both,
  vendored `fastapi`, `starlette`, `sqlalchemy` and `six.py`, and
  `fastapi-0.110.0.dist-info`).
  `build` is skipped and reported, and the HTTP edge and the ORM edge both
  stay, with nothing ambiguous.
- `cli.rs` `a_staged_copy_without_an_install_record_is_read_and_named`: a
  stale `cp -r` copy in `build/` that still serves a route deleted from
  `src/`. It pins the known limit, a call to the deleted route matching the
  copy, and that the summary names `build` on its `read as source` line.
- `cli.rs` `trace_and_blast_name_the_skipped_directories`: the text line, the
  not-found hint in text and JSON, the JSON error document's keys, and
  silence when nothing was skipped.
- `diff_cli.rs`:
  - `a_directory_read_in_one_tree_only_is_reported_and_warned_about`: text,
    and Markdown with code spans for the path and the rule's file names;
  - `a_directory_read_only_before_is_labelled_so`;
  - `build_output_present_in_one_tree_only_is_noted_without_a_warning`: a tree
    against the same tree plus `dist/`, `coverage/` and `target/`, with the
    build output first in the after tree, then in the before tree;
  - `a_directory_under_one_the_other_tree_skipped_gets_no_label`;
  - `the_warning_names_five_directories_and_counts_the_rest`, plural wording
    included;
  - `a_directory_skipped_in_both_trees_is_noted_without_a_warning`.
- `schema.rs` `every_document_conforms_with_build_named_directories`
  (summary, trace, blast, diff, parse, normalize and match over a tree with
  one build-named directory skipped and one read, validated against the 1.3
  schema, each carrying both lists) and
  `the_schema_states_the_skip_rule_word_for_word`.

`experiment/tui/test/files.js` compares the scan's always-skipped and output
name sets with `discovery.rs`'s lists in both directions, and builds one tree
per clause of the rule (44 cases, 46 checks in all), with the name lists read
from `discovery.rs`. Each case was also run through the release binary's
discovery, and every count agreed. `experiment/tui/test/summary.js` checks
the "not read:" row: no row when nothing was skipped, the noun, five paths
and a count, a name within the 49 columns the output pane has at 80, the rule
equal to `discovery.rs`'s `SKIP_RULE`, and "every analysed file was read".

The Markdown was rendered with the CommonMark renderer VitePress bundles
(markdown-it), over two trees holding `a``b/dist` and a directory whose name puts a
Markdown link between two runs of two backticks, beside a directory read in
one tree only. The rule
rendered with `<code>__init__.py</code>` and `<code>*.dist-info</code>`, each
path stayed in one `<code>` element, and no link was made. `code`'s outputs
for a path holding one backtick, runs of two and three, and a backtick at
either end each rendered as one span holding the path exactly.

Each part of the fix was switched off or changed in turn, 84 changes in all,
and the suites that could notice were run: `cargo test -p cartograph-pipeline
--lib` (which holds the `discovery.rs` and `incremental.rs` tests), the `cli`,
`diff_cli` and `schema` test binaries for the Rust changes, the CLI's own unit
tests (`cargo test -p cartograph-cli --bin cartograph`) with `diff_cli` for
`code`, and the two terminal interface checks for theirs. The file was
restored after each change, and the run checked it was. The table lists every
test that failed; the terminal interface's are named by case. Every change
made at least one test fail, and none failed only by not compiling. Earlier
rounds left survivors that added tests: a twin's extension compared
case-sensitively and the warning's check that the after tree read the
directory (round 3), and, found by review D5 and C4, `__init__.pyi` counted as
a package, output names matched in any case, `.tsx` dropped from the
terminal interface's scan, and a name dropped from `discovery.rs`'s list
while the scan kept it (this round). The rows for the read list, `cdk.out`, the
rule's file names in Markdown, `code`'s fence and padding, the terminal
interface's name sets and those three clauses are new this round. The `holds_source` branch for a
directory it cannot list is pinned only by the Unix test, which does not run
on the Windows machine these changes were run on, so no change to it is in
the table.

| Part switched off or changed | Tests that fail |
|---|---|
| the source check (the name alone decides) | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed`, `an_egg_info_or_a_file_named_like_a_record_does_not_make_output`, `skip_names_each_reason`, `the_directory_lists_are_sorted`, `typescript_beside_its_compiled_twin_is_output`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `the_warning_names_five_directories_and_counts_the_rest`; schema.rs: `every_document_conforms_with_build_named_directories` |
| the `__init__.py` clause | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed`, `an_egg_info_or_a_file_named_like_a_record_does_not_make_output`, `skip_names_each_reason`, `the_directory_lists_are_sorted`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `the_warning_names_five_directories_and_counts_the_rest`; schema.rs: `every_document_conforms_with_build_named_directories` |
| loose `.py` files counted as a package | discovery.rs: `loose_python_files_in_build_output_are_not_a_package`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original`; cli.rs: `an_analysis_with_nothing_left_to_read_names_what_was_skipped`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `the_warning_names_five_directories_and_counts_the_rest` |
| the TypeScript clause | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed`, `the_directory_lists_are_sorted`, `typescript_beside_its_compiled_twin_is_output`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original` |
| the compiled-twin check | discovery.rs: `typescript_beside_its_compiled_twin_is_output`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original`; cli.rs: `an_analysis_with_nothing_left_to_read_names_what_was_skipped` |
| the declaration exception | discovery.rs: `build_output_holding_no_source_is_skipped_and_reported`; cli.rs: `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported` |
| `.d.mts` and `.d.cts` | discovery.rs: `build_output_holding_no_source_is_skipped_and_reported`, `declarations_are_recognised_in_every_form` |
| case-insensitive declarations | discovery.rs: `build_output_holding_no_source_is_skipped_and_reported`, `declarations_are_recognised_in_every_form` |
| `styles.d.css.ts` declarations | discovery.rs: `build_output_holding_no_source_is_skipped_and_reported`, `declarations_are_recognised_in_every_form` |
| the `.dist-info` signal | discovery.rs: `a_directory_pip_installed_into_is_output_even_with_init`; incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original`; cli.rs: `a_function_staged_with_pip_install_target_is_skipped_and_its_edges_stay` |
| `.dist-info` only as a directory | discovery.rs: `an_egg_info_or_a_file_named_like_a_record_does_not_make_output` |
| `.dist-info` in any case | discovery.rs: `a_directory_pip_installed_into_is_output_even_with_init` |
| `.dist-info` needs a name before it | discovery.rs: `an_egg_info_or_a_file_named_like_a_record_does_not_make_output` |
| `.egg-info` counted as a record | discovery.rs: `an_egg_info_or_a_file_named_like_a_record_does_not_make_output` |
| `.mjs`, `.cjs` and `.jsx` twins | discovery.rs: `typescript_beside_its_compiled_twin_is_output` |
| case-insensitive twin names | discovery.rs: `typescript_beside_its_compiled_twin_is_output` |
| case-insensitive twin extensions | discovery.rs: `typescript_beside_its_compiled_twin_is_output` |
| `__init__.pyi` counted as a package | discovery.rs: `loose_python_files_in_build_output_are_not_a_package` |
| output names matched in any case | discovery.rs: `an_output_name_is_matched_exactly` |
| `.tsx` counted as TypeScript | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed` |
| `cdk.out` always skipped | discovery.rs: `dependency_and_generated_trees_are_skipped_without_a_report`, `skip_names_each_reason`; test/files.js: `"cdk.outX" is always skipped`, `the always-skipped names are discovery.rs's` |
| the report | discovery.rs: `a_directory_pip_installed_into_is_output_even_with_init`, `build_output_holding_no_source_is_skipped_and_reported`, `loose_python_files_in_build_output_are_not_a_package`, `skip_names_each_reason`, `the_directory_lists_are_sorted`, `typescript_beside_its_compiled_twin_is_output`; cli.rs: `a_function_staged_with_pip_install_target_is_skipped_and_its_edges_stay`, `an_analysis_with_nothing_left_to_read_names_what_was_skipped`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`, `trace_and_blast_name_the_skipped_directories`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_skipped_in_both_trees_is_noted_without_a_warning`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `build_output_present_in_one_tree_only_is_noted_without_a_warning`, `the_warning_names_five_directories_and_counts_the_rest`; schema.rs: `every_document_conforms_with_build_named_directories` |
| the sort | discovery.rs: `sources_sort_into_byte_order`, `the_directory_lists_are_sorted` |
| the five-path cap | discovery.rs: `the_read_line_names_five_and_counts_the_rest`, `the_skipped_line_names_five_and_counts_the_rest` |
| the rule in the skipped and read lines | discovery.rs: `the_no_sources_hint_names_skipped_directories_only_when_there_are_some`, `the_read_line_names_five_and_counts_the_rest`, `the_skipped_line_names_five_and_counts_the_rest`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `an_analysis_with_nothing_left_to_read_names_what_was_skipped`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`, `trace_and_blast_name_the_skipped_directories`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `build_output_present_in_one_tree_only_is_noted_without_a_warning` |
| the skipped directories in the no-sources hint | discovery.rs: `the_no_sources_hint_names_skipped_directories_only_when_there_are_some`; cli.rs: `an_analysis_with_nothing_left_to_read_names_what_was_skipped` |
| the summary's `skipped` line | cli.rs: `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported` |
| `every analysed file parsed cleanly` | cli.rs: `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported` |
| the line at the end of `trace` and `blast` text | cli.rs: `trace_and_blast_name_the_skipped_directories` |
| the skipped directories in the not-found hint | cli.rs: `trace_and_blast_name_the_skipped_directories` |
| the read list | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed`, `an_egg_info_or_a_file_named_like_a_record_does_not_make_output`, `skip_names_each_reason`, `the_directory_lists_are_sorted`, `typescript_beside_its_compiled_twin_is_output`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`; schema.rs: `every_document_conforms_with_build_named_directories` |
| the read list holding only output names | discovery.rs: `a_directory_named_like_build_output_that_holds_source_is_analysed`, `a_directory_pip_installed_into_is_output_even_with_init`, `an_egg_info_or_a_file_named_like_a_record_does_not_make_output`, `an_output_name_is_matched_exactly`, `build_output_holding_no_source_is_skipped_and_reported`, `dependency_and_generated_trees_are_skipped_without_a_report`, `loose_python_files_in_build_output_are_not_a_package`, `skip_names_each_reason`, `the_directory_lists_are_sorted`, `typescript_beside_its_compiled_twin_is_output`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`; schema.rs: `every_document_conforms_with_build_named_directories` |
| the read list's sort | discovery.rs: `sources_sort_into_byte_order`, `the_directory_lists_are_sorted` |
| `Repository` carrying the read list | cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported`; schema.rs: `every_document_conforms_with_build_named_directories` |
| the summary's `read as source` line | cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported` |
| the read line's verb | discovery.rs: `the_read_line_names_five_and_counts_the_rest`; cli.rs: `a_staged_copy_without_an_install_record_is_read_and_named`, `build_output_is_skipped_only_when_it_holds_no_source_and_is_reported` |
| the before tree's list in `diff` | diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_skipped_in_both_trees_is_noted_without_a_warning`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `build_output_present_in_one_tree_only_is_noted_without_a_warning`; schema.rs: `every_document_conforms_with_build_named_directories` |
| `diff`'s one-tree warning | diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `the_warning_names_five_directories_and_counts_the_rest` |
| the warning's check that the after tree read the directory | diff_cli.rs: `build_output_present_in_one_tree_only_is_noted_without_a_warning` |
| the warning's check that the before tree read the directory | diff_cli.rs: `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `build_output_present_in_one_tree_only_is_noted_without_a_warning` |
| `Analysis` carrying its files | diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about`, `a_directory_read_only_before_is_labelled_so`, `a_directory_under_one_the_other_tree_skipped_gets_no_label`, `the_warning_names_five_directories_and_counts_the_rest` |
| the warning's five-path cap | diff_cli.rs: `the_warning_names_five_directories_and_counts_the_rest` |
| the warning's plural | diff_cli.rs: `the_warning_names_five_directories_and_counts_the_rest` |
| Markdown code spans | diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about` |
| the rule's file names in Markdown code spans | discovery.rs: `the_skipped_line_names_five_and_counts_the_rest`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about` |
| `*.dist-info` in a code span | discovery.rs: `the_skipped_line_names_five_and_counts_the_rest`; diff_cli.rs: `a_directory_read_in_one_tree_only_is_reported_and_warned_about` |
| a code span's fence one longer than the longest backtick run | diff_cmd.rs: `a_backtick_at_either_end_is_padded`, `a_path_holding_backticks_stays_in_one_code_span` |
| the space padding a path that starts or ends with a backtick | diff_cmd.rs: `a_backtick_at_either_end_is_padded` |
| the padding after a trailing backtick | diff_cmd.rs: `a_backtick_at_either_end_is_padded` |
| `copy_sources` calling `discovery::skip` | incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original` |
| `copy_sources`' case-insensitive extensions | incremental.rs: `the_copy_holds_what_discovery_reads_in_the_original` |
| TUI: the `__init__.py` clause | test/files.js: `__init__.py makes a build folder a package`, `a file named .dist-info is not the record`, `a folder named only .dist-info is not a record`, `an .egg-info folder does not make output` |
| TUI: the TypeScript clause | test/files.js: `TypeScript with no twin is source`, `a .d..ts file is not a declaration`, `a .py file is no twin`, `a .tsx file with no twin is source, counted as TypeScript`, `a source extension is read in any ASCII case`, `one file with no twin makes the folder source`, `only ASCII letters are folded` |
| TUI: the compiled-twin check | test/files.js: `a .cjs twin makes output`, `a .js twin makes output`, `a .jsx twin makes output`, `a .mjs twin makes output`, `a twin's extension is compared in any ASCII case`, `a twin's name is compared in any ASCII case` |
| TUI: the declaration exception | test/files.js: `a .d.<ext>.ts declaration is not source`, `a .d.cts declaration is not source`, `a .d.mts declaration is not source`, `a .d.ts declaration is not source`, `a declaration is matched in any ASCII case` |
| TUI: `.mjs` twins | test/files.js: `a .mjs twin makes output` |
| TUI: the `.dist-info` signal | test/files.js: `a .dist-info folder is matched in any ASCII case`, `a .dist-info folder makes output` |
| TUI: `.dist-info` only as a directory | test/files.js: `a file named .dist-info is not the record` |
| TUI: `.dist-info` in any case | test/files.js: `a .dist-info folder is matched in any ASCII case` |
| TUI: ASCII-only case folding | test/files.js: `only ASCII letters are folded` |
| TUI: an always-skipped name (`migrations`) | test/files.js: `"migrations" is always skipped`, `the always-skipped names are discovery.rs's` |
| TUI: hidden folders | test/files.js: `a hidden folder is always skipped` |
| TUI: `.js` twins | test/files.js: `a .js twin makes output`, `a twin's extension is compared in any ASCII case`, `a twin's name is compared in any ASCII case` |
| TUI: `.cjs` twins | test/files.js: `a .cjs twin makes output` |
| TUI: `.jsx` twins | test/files.js: `a .jsx twin makes output` |
| TUI: `.d.mts` and `.d.cts` | test/files.js: `a .d.cts declaration is not source`, `a .d.mts declaration is not source` |
| TUI: `styles.d.css.ts` declarations | test/files.js: `a .d.<ext>.ts declaration is not source` |
| TUI: case-insensitive declarations | test/files.js: `a declaration is matched in any ASCII case` |
| TUI: case-insensitive extensions | test/files.js: `a source extension is read in any ASCII case` |
| TUI: case-insensitive twin names | test/files.js: `a twin's name is compared in any ASCII case` |
| TUI: `.dist-info` needs a name before it | test/files.js: `a folder named only .dist-info is not a record` |
| TUI: an output name (`coverage`) | test/files.js: `"coverage" is an output name`, `a .d.<ext>.ts declaration is not source`, `a .d.cts declaration is not source`, `a .d.mts declaration is not source`, `a .d.ts declaration is not source`, `a declaration is matched in any ASCII case`, `the output names are discovery.rs's` |
| TUI: `cdk.out` always skipped | test/files.js: `"cdk.out" is always skipped`, `a CDK cloud assembly is always skipped`, `the always-skipped names are discovery.rs's` |
| TUI: `__init__.pyi` counted as a package | test/files.js: `__init__.pyi alone does not make a package` |
| TUI: output names matched in any case | test/files.js: `output names are matched exactly, so Build is read` |
| TUI: `.tsx` counted as TypeScript | test/files.js: `a .tsx file with no twin is source, counted as TypeScript` |
| TUI: an extra always-skipped name (`src`) | test/files.js: `the always-skipped names are discovery.rs's` |
| TUI: a name dropped from `discovery.rs` (`site-packages`) | test/files.js: `the always-skipped names are discovery.rs's` |
| TUI: an extra output name (`release`) | test/files.js: `the output names are discovery.rs's` |
| TUI: the paths lead the row | test/summary.js: `a name shows at 80 columns`, `five folders, all named`, `one folder, singular`, `seven folders, five named and two counted` |
| TUI: the row's five-path cap | test/summary.js: `seven folders, five named and two counted` |
| TUI: the row's noun | test/summary.js: `one folder, singular` |
| TUI: the rule word for word (one word changed) | test/summary.js: `the rule is discovery.rs's, word for word` |
| TUI: `every analysed file was read` | test/summary.js: `unreadable parts, every analysed file read` |

## Measurement (release builds, summary and `match --json`, `cf354d5` → fix)

| Repository | Files | Graph edges | Lost | HTTP edges | Skipped and reported | Read and named |
|---|---|---|---|---|---|---|
| InvenTree `d96174c` | 1,047 → 1,072 | 1,826 → 2,130 | 0 | 14, unchanged | `docs/docs/assets/images/build` (images only) | `src/backend/InvenTree/build`, `src/frontend/src/pages/build`, `src/frontend/src/tables/build` |
| Sentry | 18,137 → 18,144 | unchanged | 0 | unchanged | none | `src/sentry/build` |
| Plane, Label Studio, Paperless-ngx, Redash | unchanged | unchanged | 0 | unchanged | none | none |

- **InvenTree's 304 new edges all start or end in the 25 restored files.**
  They are 288 ORM accesses, 13 calls and 3 queries. Three were checked
  against the source lines, and each is correct, for example
  `Build.objects.get(pk=build_id)` in `build/tasks.py` → `Build`.
- **No edge was lost** on any repository. Adding the files made no earlier
  resolution ambiguous.
- **Sentry reads its `sentry.build` package**, the 7 files directly in
  `src/sentry/build/`. They add 18 symbols and change no edge.
- **The read list names exactly the source directories this issue is
  about**: InvenTree's `build` app and its two frontend directories, and
  Sentry's `sentry.build`. No other build-named directory is read on any of
  the six, so none holds a copy read by mistake.
- **Every round of the rule measures the same.** Against the baseline, the
  first fix, the second, the third and this one lose and gain the same edges
  on all six repositories. This round's documents equal the third's in every
  summary total, language count, skipped list, graph edge (with its
  confidence and location) and match decision; only the new
  `read_build_named_directories` field was added. None of the six has a
  `cdk.out` directory or a build-named directory on which the rules
  disagree, so the `.dist-info` signal, `cdk.out` and the other changes of
  the last two rounds are measured only by the tests above and by the
  reviewers' fixtures.
- **The reviewers' fixtures, through this round's release binary:** both
  stale-copy fixtures (`stale-layer` and `n1-stale-staged-copy`) still read
  `build/` and still match the deleted route into it, and the summary now
  prints `read as source  1 directory named build, dist, coverage or target
  analysed: build; …` and `--json` lists `["build"]`. The CDK fixture
  (`p13-lambda`) now reads 3 files instead of 5, with 2 edges instead of 0
  and nothing ambiguous.

## Known limits

The rule reads what a directory holds, not how it was made, so it can be
wrong both ways.

Read although it is output:

- A plain copy of a package into `build/` (`cp -r`, no `pip install -t`) is
  read. Its duplicates can make the real routes and models ambiguous and
  erase correct edges. A stale copy does worse: its routes and models give
  confident edges into the copy, so a call to a route deleted from the source
  matches the copy's route and the no-match result that would show the dead
  call is hidden. The `.dist-info` signal catches only a directory pip
  installed into. The summary's `read as source` line and
  `repository.read_build_named_directories` name every build-named directory
  read, so such a copy can be seen there.
- A build tool that writes a regular package (`__init__.py` and all) or
  TypeScript without compiled JavaScript directly into its output directory
  has that directory read, and named on the same line.
- A file with a TypeScript extension that is not TypeScript, such as an
  MPEG-TS video segment or a Qt Linguist translation, counts as TypeScript
  source. One such file directly in a build-named directory makes the whole
  directory read, with every source file in it. Elsewhere discovery has
  always read such files, and the effect is an unparseable-region diagnostic.
- Ignore rules are not consulted. Honouring them would catch the cases above
  that a repository ignores; it would need either a gitignore matcher written
  here or a new dependency (QG-006), and was left out.

Skipped although it is source, and reported:

- TypeScript compiled in place (`tsc` with no `outDir`, the layout `cdk init`
  creates) puts `index.js` beside `index.ts`, so a build-named source
  directory compiled that way is skipped.
- Only the directory itself is examined. One whose source sits only in
  subdirectories is skipped: a namespace package, `components/build/Card/`, a
  Next.js `app/build/[buildId]/` or SvelteKit `routes/build/[id]/` segment, a
  monorepo's `packages/build/src/`.
- A build-named directory that cannot be listed counts as holding no source,
  so it is skipped and reported, where any other directory that cannot be
  listed fails the walk. The report states the rule, not a reason found in
  the directory, so it does not claim its contents were checked.

Not reported everywhere:

- A JSON error document carries no `repository` object, so it has neither
  list. The `symbol-not-found` and `no-supported-sources` errors name the
  skipped directories in their hint; other errors do not.
- The text forms of `parse`, `normalize` and `match` do not name the skipped
  directories; their `--json` documents do. `normalize` with nothing left to
  read reports 0 files rather than an error, as before.
- The directories read because they hold source are named only on the
  summary's `read as source` line and in the `--json` documents. The text of
  `trace`, `blast`, `parse`, `normalize` and `match` does not name them, nor
  does any form of `diff`, and `diff` does not carry the before tree's list.
  The terminal interface does not show them.
- The other clients name neither list. The MCP server's `map`, `trace`,
  `blast` and `diff` answers carry no repository description, and its
  `trace` and `blast` symbol-not-found errors are bare. The terminal
  interface's trace, blast, gaps and map screens do not name the skipped
  directories; its summary screen does, and its not-found message shows the
  CLI's hint. The desktop window and the browser explorer show neither: their
  report (`crates/cartograph-desktop/src/report.rs`, experimental under the
  proposed ADR-0024) carries no list.
- Test and benchmark walkers outside the pipeline crate keep their own copies
  of the old list: the three in
  `crates/cartograph-resolver/tests/read_dependencies.rs`, which list files
  rather than run discovery, and the frozen M07/M08 harness in `benchmarks/`.
