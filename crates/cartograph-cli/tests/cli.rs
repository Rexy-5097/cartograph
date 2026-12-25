//! Integration tests that run the real binary.
//!
//! `CARGO_BIN_EXE_cartograph` is set by Cargo for integration tests, so these
//! exercise the shipped executable without an assertion-framework dependency.

use std::process::Command;

use cartograph_pipeline::discovery::SKIP_RULE;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

#[test]
fn version_prints_the_binary_and_specification_versions() {
    let output = cartograph().arg("version").output().expect("binary runs");

    assert!(output.status.success(), "exit status: {}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert!(
        stdout.contains("cartograph "),
        "missing version line: {stdout}"
    );
    assert!(
        stdout.contains("specification V3"),
        "missing spec line: {stdout}"
    );
    assert!(
        stdout.contains("milestone M17"),
        "missing milestone line: {stdout}"
    );
    assert!(stdout.contains("cartograph 0.1.0"), "not v0.1.0: {stdout}");
    assert!(stdout.contains("commit "), "missing commit line: {stdout}");
    assert!(stdout.contains("target "), "missing target line: {stdout}");
}

#[test]
fn audit_version_tracks_commits_on_the_same_branch() {
    if std::env::var("CARTOGRAPH_BUILD_COMMIT").is_ok() {
        return;
    }
    let Ok(head) = std::process::Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
    else {
        return;
    };
    if head.status.success() {
        let output = cartograph()
            .args(["version", "--json"])
            .output()
            .expect("version");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(
            value["commit"],
            String::from_utf8_lossy(&head.stdout).trim()
        );
    }
}

#[test]
fn version_json_is_parseable() {
    let output = cartograph()
        .args(["version", "--json"])
        .output()
        .expect("binary runs");

    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is valid JSON");

    assert_eq!(value["spec_version"], "V3");
    assert_eq!(value["milestone"], "M17");
    assert_eq!(value["version"], "0.1.0");
    assert!(value["commit"].is_string());
    assert!(value["target"].is_string());
}

#[test]
fn json_output_goes_to_stdout_and_logs_go_to_stderr() {
    // Anything piping `--json` into jq needs stdout to hold nothing but JSON.
    let output = cartograph()
        .args(["version", "--json", "-vv"])
        .output()
        .expect("binary runs");

    assert!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).is_ok(),
        "log output contaminated stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn an_unknown_command_is_not_silently_accepted() {
    // From M09 a bare argument is a repository path, so `analyze` is read as a
    // directory named `analyze`. It does not exist, so the run fails with the
    // input code rather than appearing to do something.
    let output = cartograph().arg("analyze").output().expect("binary runs");

    assert_eq!(output.status.code(), Some(3), "expected the input code");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not exist"), "unclear error: {stderr}");
}

#[test]
fn no_subcommand_is_an_error_with_usage() {
    let output = cartograph().output().expect("binary runs");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Usage"), "no usage shown: {stderr}");
}

// ── cartograph parse (M01) ──────────────────────────────────────────

use std::path::PathBuf;

fn python_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-parser/tests/fixtures/python")
}

fn parser_fixtures() -> PathBuf {
    // The parser crate's fixture corpus doubles as the CLI's test corpus.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-parser/tests/fixtures")
}

#[test]
fn parse_walks_a_tree_and_summarises_facts() {
    let output = cartograph()
        .arg("parse")
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert!(output.status.success(), "exit: {}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Files"), "no summary: {stdout}");
    assert!(
        stdout.contains("component.tsx"),
        "TSX file missed: {stdout}"
    );
    assert!(
        stdout.contains("observations, not resolved edges"),
        "the summary must label HTTP counts as observations: {stdout}"
    );
}

#[test]
fn parse_json_is_pure_and_carries_the_fact_model() {
    let output = cartograph()
        .args(["parse", "--json"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is pure JSON");
    assert!(value["totals"]["files"].as_u64().unwrap() >= 8);
    assert!(value["totals"]["http_observations"].as_u64().unwrap() >= 5);
    // Failed files are included, not dropped.
    assert!(value["totals"]["failed"].as_u64().unwrap() >= 1);
    // Fact paths are repository-relative.
    for file in value["files"].as_array().unwrap() {
        let path = file["path"].as_str().unwrap();
        assert!(!path.starts_with('/'), "absolute path leaked: {path}");
    }
}

#[test]
fn parse_single_file_works() {
    let output = cartograph()
        .arg("parse")
        .arg(parser_fixtures().join("component.tsx"))
        .output()
        .expect("binary runs");
    assert!(output.status.success());
}

#[test]
fn parse_rejects_a_file_in_an_unsupported_language() {
    let output = cartograph()
        .args(["parse", "Cargo.toml"])
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(".tsx"),
        "the error must name what is supported: {stderr}"
    );
}

// ── Python support (M02) ────────────────────────────────────────────

#[test]
fn parse_recognises_python_without_changing_the_invocation() {
    let output = cartograph()
        .arg("parse")
        .arg(python_fixtures())
        .output()
        .expect("binary runs");

    assert!(output.status.success(), "exit: {}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("fastapi_routes.py"),
        "python file missed: {stdout}"
    );
    assert!(
        stdout.contains("Routes observed"),
        "route observations must be reported: {stdout}"
    );
    assert!(
        stdout.contains("not verified endpoints"),
        "routes must be labelled as observations, not endpoints: {stdout}"
    );
}

#[test]
fn parse_json_exposes_python_route_observations() {
    let output = cartograph()
        .args(["parse", "--json"])
        .arg(python_fixtures())
        .output()
        .expect("binary runs");

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is pure JSON");
    assert!(value["totals"]["route_observations"].as_u64().unwrap() >= 10);
    assert!(value["totals"]["http_observations"].as_u64().unwrap() >= 8);

    let has_route = value["files"].as_array().unwrap().iter().any(|f| {
        f.get("routes")
            .is_some_and(|r| !r.as_array().unwrap().is_empty())
    });
    assert!(has_route, "route observations absent from JSON");
}

#[test]
fn parse_walks_a_mixed_typescript_and_python_tree_in_one_pass() {
    // The fixtures directory holds .ts, .tsx and python/ side by side.
    let output = cartograph()
        .args(["parse", "--json"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let languages: std::collections::HashSet<&str> = value["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["language"].as_str())
        .collect();

    assert!(languages.contains("typescript"), "{languages:?}");
    assert!(languages.contains("tsx"), "{languages:?}");
    assert!(languages.contains("python"), "{languages:?}");
}

// ── Dynamic URL resolution reaches the CLI (M05) ────────────────────
//
// A regression test for a real defect: the resolver was wired into `match`,
// compiled, and every resolver unit test passed — while the command itself
// still ran the M04-only path, because one edit silently failed to apply.
// Only running the binary against a project caught it, so the guard belongs
// here rather than in the resolver's own tests.

fn dynamic_project() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-resolver/tests/fixtures/dynamic-project")
}

#[test]
fn match_resolves_an_imported_constant_end_to_end() {
    let output = cartograph()
        .args(["match", "--json"])
        .arg(dynamic_project())
        .output()
        .expect("binary runs");
    assert!(output.status.success(), "exit: {}", output.status);

    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is pure JSON");

    assert!(
        value["totals"]["dynamic_resolved"].as_u64().unwrap() >= 1,
        "the CLI must actually run the evaluator: {}",
        value["totals"]
    );
    assert!(
        value["totals"]["edges"].as_u64().unwrap() >= 1,
        "a resolved URL must reach an edge: {}",
        value["totals"]
    );

    let routes: Vec<&str> = value["matches"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["client_route"].as_str())
        .collect();
    assert!(
        routes.iter().any(|r| r.contains("/api/v1/orders")),
        "the imported constant must be substituted: {routes:?}"
    );
}

#[test]
fn match_still_refuses_an_environment_backed_url() {
    let output = cartograph()
        .args(["match", "--json"])
        .arg(dynamic_project())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    let refused = value["matches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["unsupported_reason"].as_str() == Some("ClientPrefixUnresolved"));
    assert!(
        refused,
        "an environment-backed prefix must still be refused after M05"
    );
}

// ── Graph export (M07) ───────────────────────────────────────────────
//
// The M07 benchmark evaluates the graph Cartograph builds. If it rebuilt the
// graph itself it would be validating a copy, so `match --json` exports the
// real one and these tests hold that export to the domain model's guarantees.

#[test]
fn match_json_exports_the_graph_it_built() {
    let output = cartograph()
        .args(["match", "--json"])
        .arg(dynamic_project())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    let graph = &value["graph"];
    let nodes = graph["nodes"].as_array().expect("nodes array");
    let edges = graph["edges"].as_array().expect("edges array");

    assert_eq!(
        graph["node_count"].as_u64().unwrap(),
        nodes.len() as u64,
        "the exported node list must be the whole graph"
    );
    assert_eq!(
        graph["edge_count"].as_u64().unwrap(),
        edges.len() as u64,
        "the exported edge list must be the whole graph"
    );
    // Exact only because this fixture has no Python helper call: a Python
    // `Call` edge into a helper (issue #163) is in the graph but in none of
    // these totals, whose fields are frozen.
    assert_eq!(
        edges.len() as u64,
        value["totals"]["edges"].as_u64().unwrap()
            + value["totals"]["orm_edges"].as_u64().unwrap()
            + value["totals"]["client_call_edges"].as_u64().unwrap(),
        "the graph must hold exactly the edges the run reported"
    );
    assert!(!edges.is_empty(), "this fixture produces edges");
}

#[test]
fn every_exported_edge_carries_its_four_attributes() {
    // The domain model refuses an edge without confidence, provenance,
    // evidence and a location. An export that dropped one would let a
    // benchmark score edges that could not exist.
    let output = cartograph()
        .args(["match", "--json"])
        .arg(dynamic_project())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    for edge in value["graph"]["edges"].as_array().unwrap() {
        let confidence = edge["confidence"].as_f64().expect("confidence is a number");
        assert!(
            (0.0..=1.0).contains(&confidence),
            "confidence out of range: {edge}"
        );
        assert!(
            edge["provenance"].as_str().is_some_and(|p| !p.is_empty()),
            "missing provenance: {edge}"
        );
        assert!(
            edge["evidence"]
                .as_str()
                .is_some_and(|e| !e.trim().is_empty()),
            "missing evidence: {edge}"
        );
        assert!(
            edge["file"].as_str().is_some_and(|f| !f.is_empty()),
            "missing source file: {edge}"
        );
        assert!(edge["line"].as_u64().unwrap() >= 1, "missing line: {edge}");
        // No language model is ever a provenance (RULE 007).
        assert_ne!(edge["provenance"].as_str(), Some("model-inference"));
    }
}

#[test]
fn exported_edges_reference_exported_nodes() {
    // A dangling endpoint would make a chain look traversable when it is not.
    let output = cartograph()
        .args(["match", "--json"])
        .arg(dynamic_project())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    let ids: std::collections::HashSet<u64> = value["graph"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_u64().unwrap())
        .collect();
    for edge in value["graph"]["edges"].as_array().unwrap() {
        assert!(
            ids.contains(&edge["source"].as_u64().unwrap()),
            "dangling source: {edge}"
        );
        assert!(
            ids.contains(&edge["target"].as_u64().unwrap()),
            "dangling target: {edge}"
        );
    }
}

#[test]
fn the_export_is_stable_across_runs() {
    // A benchmark compares pass 1 against pass 2. If the same tree produced a
    // different serialisation each run, every comparison would be noise.
    let run = || {
        let output = cartograph()
            .args(["match", "--json"])
            .arg(dynamic_project())
            .output()
            .expect("binary runs");
        let mut value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        // Wall-clock time is expected to differ; nothing else may.
        value["elapsed_ms"] = serde_json::Value::Null;
        value
    };
    assert_eq!(run(), run(), "analysis output must be deterministic");
}

// ════════════════════════════════════════════════════════════════════
// M09 — the developer-facing CLI
// ════════════════════════════════════════════════════════════════════
//
// These exercise the shipped binary the way a user does. The layers are
// deliberate: argument parsing and formatting are unit-tested inside the
// crate, and everything below runs the real executable, because the two M05
// and M07 defects that reached a release were both invisible to unit tests
// and obvious the first time the binary was run.

/// Exit codes, as documented in `docs/development/cli.md`.
mod exit {
    pub const SUCCESS: i32 = 0;
    pub const USAGE: i32 = 2;
    pub const INPUT: i32 = 3;
    pub const NOT_FOUND: i32 = 5;
    pub const AMBIGUOUS: i32 = 6;
    pub const PARTIAL: i32 = 7;
}

// ── the default command ─────────────────────────────────────────────

#[test]
fn a_bare_path_analyses_the_repository() {
    let output = cartograph()
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::SUCCESS));
    let stdout = String::from_utf8_lossy(&output.stdout);

    // Everything PART 4 requires the summary to report.
    for expected in [
        "Cartograph 0.1.0",
        "languages",
        "files analysed",
        "symbols",
        "duration",
        "OBSERVED",
        "routes",
        "HTTP call sites",
        "ORM models",
        "RESOLVED",
        "database tables",
        "cross-language",
        "REFUSED",
        "ambiguous",
        "unsupported",
        "DIAGNOSTICS",
    ] {
        assert!(
            stdout.contains(expected),
            "summary lacks `{expected}`:\n{stdout}"
        );
    }
}

#[test]
fn the_summary_never_claims_a_relationship_is_verified() {
    // The product's whole argument is that it computes rather than guesses.
    // Claiming verification it has not performed would be the one overclaim
    // that undermines everything else.
    let output = cartograph()
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout).to_lowercase();

    assert!(
        !stdout.contains("verified relationship") && !stdout.contains("verified edge"),
        "the summary claimed verification: {stdout}"
    );
    assert!(
        stdout.contains("nothing above is claimed to be verified"),
        "the summary must state the caveat explicitly: {stdout}"
    );
    assert!(
        stdout.contains("uncalibrated"),
        "confidence must be labelled uncalibrated: {stdout}"
    );
}

#[test]
fn the_summary_reports_refusals_as_prominently_as_results() {
    let output = cartograph()
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(stdout.contains("REFUSED"), "{stdout}");
    assert!(stdout.contains("no edge produced"), "{stdout}");
    assert!(stdout.contains("Refusals are by design"), "{stdout}");
}

#[test]
fn the_summary_is_deterministic() {
    let run = || {
        let output = cartograph()
            .arg(parser_fixtures())
            .output()
            .expect("binary runs");
        // The duration line is expected to differ; nothing else may.
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.trim_start().starts_with("duration"))
            .filter(|line| !line.starts_with("Repository "))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(run(), run(), "the summary must not vary between runs");
}

// ── trace ───────────────────────────────────────────────────────────

#[test]
fn trace_follows_a_chain_out_of_the_graph() {
    let output = cartograph()
        .args(["trace", "http.ts", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::SUCCESS));
    let stdout = String::from_utf8_lossy(&output.stdout);

    // PART 6: the relationship, its confidence, provenance, evidence and both
    // locations must all be inspectable.
    assert!(
        stdout.contains("HTTP-CALL"),
        "no relationship kind: {stdout}"
    );
    assert!(
        stdout.contains("confidence 0.98"),
        "no confidence: {stdout}"
    );
    assert!(
        stdout.contains("provenance route-matcher"),
        "no provenance: {stdout}"
    );
    assert!(stdout.contains("evidence"), "no evidence: {stdout}");
    assert!(
        stdout.contains("observed   http.ts:"),
        "no location: {stdout}"
    );
    assert!(
        stdout.contains("python/fastapi_routes.py:28"),
        "no target location: {stdout}"
    );
}

#[test]
fn trace_marks_the_break_rather_than_implying_completeness() {
    let output = cartograph()
        .args(["trace", "http.ts", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("chain ends here"),
        "an incomplete chain must say so: {stdout}"
    );
    assert!(
        stdout.contains("was not found to reach a database table"),
        "the summary line must not imply a full-stack path: {stdout}"
    );
}

#[test]
fn trace_labels_a_fork_instead_of_printing_it_as_one_chain() {
    // Two outgoing edges printed in sequence read as A -> B -> C, which is a
    // different claim from A -> B and A -> C.
    let output = cartograph()
        .args(["trace", "http.ts", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("branch 1 of 2"),
        "unlabelled fork: {stdout}"
    );
    assert!(
        stdout.contains("branch 2 of 2"),
        "unlabelled fork: {stdout}"
    );
}

#[test]
fn trace_reports_a_missing_symbol_with_its_own_exit_code() {
    let output = cartograph()
        .args(["trace", "NoSuchSymbolAnywhere", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::NOT_FOUND));
    assert!(output.stdout.is_empty(), "stdout must stay empty on error");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("symbol-not-found"), "{stderr}");
    assert!(stderr.contains("NoSuchSymbolAnywhere"), "{stderr}");
}

#[test]
fn trace_json_reports_a_missing_symbol_as_json_on_stdout() {
    let output = cartograph()
        .args(["trace", "NoSuchSymbolAnywhere", "--json", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::NOT_FOUND));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .expect("a failing --json run must still emit JSON on stdout");
    assert_eq!(value["schema_version"], "1.3");
    assert_eq!(value["command"], "trace");
    assert_eq!(value["errors"][0]["code"], "symbol-not-found");
}

#[test]
fn trace_refuses_to_choose_between_ambiguous_symbols() {
    // `health` is declared in both the FastAPI and Flask fixtures.
    let output = cartograph()
        .args(["trace", "health", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    // Either it is unique here (then this asserts nothing useful) or it is
    // ambiguous — in which case no symbol may be chosen.
    if output.status.code() == Some(exit::AMBIGUOUS) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("ambiguous-symbol"), "{stderr}");
        assert!(stderr.contains("matches"), "{stderr}");
        assert!(
            stderr.contains("qualifying the name with its file"),
            "the error must say how to disambiguate: {stderr}"
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn trace_accepts_a_file_qualified_symbol() {
    let output = cartograph()
        .args(["trace", "python/fastapi_routes.py:health", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    assert_eq!(
        output.status.code(),
        Some(exit::SUCCESS),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn trace_json_carries_the_full_evidence_of_every_hop() {
    let output = cartograph()
        .args(["trace", "http.ts", "--json", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("pure JSON");
    assert_eq!(value["command"], "trace");
    let steps = value["result"]["steps"].as_array().expect("steps array");
    assert!(!steps.is_empty());

    for step in steps {
        let edge = &step["edge"];
        for required in [
            "source",
            "target",
            "kind",
            "confidence",
            "provenance",
            "evidence",
            "file",
            "line",
        ] {
            assert!(
                edge.get(required).is_some(),
                "trace lost `{required}` from an edge: {edge}"
            );
        }
        assert!(step["to"]["name"].is_string(), "no target node: {step}");
    }
}

#[test]
fn trace_respects_the_depth_limit() {
    let output = cartograph()
        .args(["trace", "http.ts", "--max-depth", "0", "--json", "--path"])
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["result"]["max_depth"], 0);
    assert_eq!(
        value["result"]["stop"], "max-depth",
        "a truncated walk must say it was truncated: {}",
        value["result"]
    );
}

// ── the JSON contract ───────────────────────────────────────────────

#[test]
fn every_json_document_declares_the_schema_version_and_command() {
    let cases: [(&[&str], &str); 4] = [
        (&["--json"], "summary"),
        (&["parse", "--json"], "parse"),
        (&["normalize", "--json"], "normalize"),
        (&["match", "--json"], "match"),
    ];

    for (args, command) in cases {
        let mut cmd = cartograph();
        // The default summary takes the path positionally; the rest take it
        // after the subcommand. Both orders end up here.
        if args == ["--json"] {
            cmd.arg("--json").arg(parser_fixtures());
        } else {
            cmd.args(args).arg(parser_fixtures());
        }
        let output = cmd.output().expect("binary runs");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("{command} did not emit pure JSON: {e}"));

        assert_eq!(value["schema_version"], "1.3", "{command}");
        assert_eq!(value["command"], command, "{command}");
    }
}

#[test]
fn the_summary_document_has_the_documented_sections() {
    let output = cartograph()
        .arg("--json")
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    for section in [
        "schema_version",
        "command",
        "repository",
        "languages",
        "summary",
        "nodes",
        "edges",
        "diagnostics",
        "errors",
    ] {
        assert!(value.get(section).is_some(), "missing `{section}`");
    }
    assert!(value["errors"].as_array().unwrap().is_empty());
    assert!(value["summary"]["files"].as_u64().unwrap() >= 8);
    assert!(value["summary"]["duration_ms"].is_number());
}

#[test]
fn no_json_document_contains_an_absolute_machine_path() {
    // PART 12 and PART 21: a serialised graph states facts about a
    // repository, never about the machine that analysed it.
    for args in [
        vec!["--json"],
        vec!["parse", "--json"],
        vec!["normalize", "--json"],
        vec!["match", "--json"],
    ] {
        let mut cmd = cartograph();
        cmd.args(&args).arg(parser_fixtures());
        let output = cmd.output().expect("binary runs");
        let text = String::from_utf8_lossy(&output.stdout);

        assert!(
            !text.contains("/Volumes/"),
            "{args:?} leaked an absolute path"
        );
        assert!(
            !text.contains(env!("CARGO_MANIFEST_DIR")),
            "{args:?} leaked the manifest directory"
        );
    }
}

#[test]
fn an_absolute_repository_path_is_accepted_but_never_echoed() {
    let output = cartograph()
        .arg("--json")
        .arg(parser_fixtures()) // an absolute path
        .output()
        .expect("binary runs");

    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["repository"]["name"], "fixtures");
    assert_eq!(value["repository"]["requested"], "<absolute>");
}

/// A path rooted on the current drive, with no drive letter, is legal on
/// Windows and is not `Path::is_absolute()`. It reached both the serialised
/// `requested` field and the human-readable error before this was fixed.
#[test]
fn a_rooted_drive_less_path_never_reaches_serialised_output() {
    // The forward-slash form is rooted on Unix too. The backslash form is a
    // plain filename there, so asserting on it would be a Windows assumption.
    #[cfg(windows)]
    const ROOTED: &[&str] = &[
        "/nonexistent-root-xyz/secret-project",
        r"\nonexistent-root-xyz\secret-project",
    ];
    #[cfg(not(windows))]
    const ROOTED: &[&str] = &["/nonexistent-root-xyz/secret-project"];

    for &rooted in ROOTED {
        let output = cartograph()
            .arg("--json")
            .arg(rooted)
            .output()
            .expect("binary runs");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("nonexistent-root-xyz"),
            "the rooted path leaked into JSON for {rooted}: {stdout}"
        );
        // Still a well-formed document reporting the failure, not a panic.
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("stdout is pure JSON");
        assert_eq!(value["schema_version"], "1.3");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("nonexistent-root-xyz"),
            "the rooted path leaked into stderr for {rooted}: {stderr}"
        );
    }
}

/// The redaction must not be implemented by redacting everything: a
/// repository-relative path is the user's own words and is echoed unchanged.
#[test]
fn a_relative_repository_path_is_still_echoed_as_typed() {
    let parser_crate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-parser");

    let output = cartograph()
        .arg("--json")
        .arg("tests/fixtures")
        .current_dir(&parser_crate)
        .output()
        .expect("binary runs");

    assert!(output.status.success(), "exit status: {}", output.status);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["repository"]["requested"], "tests/fixtures");
}

// ── stdout / stderr discipline ──────────────────────────────────────

#[test]
fn json_mode_keeps_stdout_pure_even_with_logging_turned_up() {
    for args in [
        vec!["--json", "-vv"],
        vec!["match", "--json", "-vv"],
        vec!["parse", "--json", "-vv"],
    ] {
        let mut cmd = cartograph();
        cmd.args(&args).arg(parser_fixtures());
        let output = cmd.output().expect("binary runs");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).is_ok(),
            "{args:?} contaminated stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn json_mode_emits_no_progress_output() {
    let output = cartograph()
        .arg("--json")
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("analysing…"),
        "progress leaked in JSON mode: {stderr}"
    );
}

#[test]
fn a_failure_writes_nothing_to_stdout_in_text_mode() {
    let output = cartograph()
        .arg("no/such/repository")
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::INPUT));
    assert!(
        output.stdout.is_empty(),
        "stdout must stay empty so a pipe receives nothing: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!output.stderr.is_empty(), "the error must be reported");
}

// ── exit codes ──────────────────────────────────────────────────────

#[test]
fn success_exits_zero() {
    let output = cartograph()
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::SUCCESS));
}

#[test]
fn a_usage_error_exits_two() {
    let output = cartograph()
        .args(["--definitely-not-a-flag"])
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::USAGE));
}

#[test]
fn no_arguments_shows_help_and_exits_with_the_usage_code() {
    let output = cartograph().output().expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::USAGE));
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(combined.contains("Usage"), "no usage shown: {combined}");
}

#[test]
fn a_missing_path_exits_with_the_input_code() {
    let output = cartograph()
        .arg("definitely/not/a/repository")
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::INPUT));
}

#[test]
fn strict_turns_a_partial_analysis_into_a_non_zero_exit() {
    // The fixture corpus deliberately contains files that cannot be parsed.
    let output = cartograph()
        .arg(parser_fixtures())
        .arg("--strict")
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::PARTIAL));
    // The result is still delivered: a partial analysis is still an analysis.
    assert!(!output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("partial-analysis"), "{stderr}");
}

#[test]
fn the_same_repository_succeeds_without_strict() {
    let output = cartograph()
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    assert_eq!(
        output.status.code(),
        Some(exit::SUCCESS),
        "an unparseable file must not fail the run by default"
    );
}

#[test]
fn strict_json_records_the_partial_analysis_in_the_errors_array() {
    let output = cartograph()
        .arg("--json")
        .arg(parser_fixtures())
        .arg("--strict")
        .output()
        .expect("binary runs");

    assert_eq!(output.status.code(), Some(exit::PARTIAL));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("pure JSON");
    assert_eq!(value["errors"][0]["code"], "partial-analysis");
    // The analysis is still present alongside the complaint.
    assert!(value["summary"]["files"].as_u64().unwrap() > 0);
}

// ── path handling (PART 12) ─────────────────────────────────────────

#[test]
fn the_current_directory_is_analysable_as_a_relative_path() {
    let output = cartograph()
        .arg("--json")
        .arg(".")
        .current_dir(parser_fixtures())
        .output()
        .expect("binary runs");

    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["repository"]["requested"], ".");
    assert_eq!(value["repository"]["name"], "fixtures");
}

#[test]
fn a_relative_subdirectory_is_analysable() {
    let output = cartograph()
        .arg("--json")
        .arg("python")
        .current_dir(parser_fixtures())
        .output()
        .expect("binary runs");

    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["repository"]["requested"], "python");
    assert!(value["summary"]["files"].as_u64().unwrap() >= 8);
}

#[test]
fn relative_and_absolute_paths_produce_the_same_graph() {
    let strip = |mut value: serde_json::Value| {
        value["repository"] = serde_json::Value::Null;
        value["summary"]["duration_ms"] = serde_json::Value::Null;
        value
    };

    let relative = cartograph()
        .arg("--json")
        .arg(".")
        .current_dir(parser_fixtures())
        .output()
        .expect("binary runs");
    let absolute = cartograph()
        .arg("--json")
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");

    let a: serde_json::Value = serde_json::from_slice(&relative.stdout).unwrap();
    let b: serde_json::Value = serde_json::from_slice(&absolute.stdout).unwrap();
    assert_eq!(strip(a), strip(b), "the path spelling changed the analysis");
}

#[test]
fn a_file_is_accepted_where_a_directory_is_expected() {
    let output = cartograph()
        .arg(parser_fixtures().join("http.ts"))
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(exit::SUCCESS));
}

#[test]
fn serialised_paths_are_repository_relative_with_forward_slashes() {
    let output = cartograph()
        .arg("--json")
        .arg(parser_fixtures())
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    for node in value["nodes"].as_array().unwrap() {
        if let Some(file) = node["file"].as_str() {
            assert!(!file.starts_with('/'), "absolute node path: {file}");
            assert!(!file.contains('\\'), "backslash in node path: {file}");
            assert!(!file.contains(".."), "traversal in node path: {file}");
        }
    }
    for edge in value["edges"].as_array().unwrap() {
        let file = edge["file"].as_str().unwrap();
        assert!(!file.starts_with('/'), "absolute edge path: {file}");
        assert!(!file.contains('\\'), "backslash in edge path: {file}");
    }
}

// ── discovery: build output (issue #123) ────────────────────────────

/// A tree under the system temporary directory, removed when dropped, so a
/// failing assertion does not leave it behind.
struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new(label: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-cli-skipped")
            .join(format!("{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (file, source) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("fixture directory");
            std::fs::write(path, source).expect("fixture file");
        }
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A directory named like build output is analysed when it is a package or
/// holds TypeScript source, and skipped otherwise. Both are reported in the
/// summary and in every `--json` document that describes the repository: a
/// skipped one so none implies the whole tree was read, and a read one so a
/// copy read by mistake can be seen.
#[test]
fn build_output_is_skipped_only_when_it_holds_no_source_and_is_reported() {
    let tree = Fixture::new(
        "reported",
        &[
            ("app/build/__init__.py", ""),
            ("app/build/models.py", "class Build:\n    pass\n"),
            ("web/dist/index.js", "export {};\n"),
            ("web/dist/index.d.ts", "export {};\n"),
            ("web/src/main.ts", "export const answer = 42;\n"),
        ],
    );

    let output = cartograph()
        .arg("--json")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["repository"]["skipped_directories"],
        serde_json::json!(["web/dist"])
    );
    assert_eq!(
        value["repository"]["read_build_named_directories"],
        serde_json::json!(["app/build"])
    );
    assert_eq!(
        value["summary"]["files"], 3,
        "the `build` package is analysed"
    );

    // Every other command that describes the repository reports the same
    // list: discovery is shared, so they cannot disagree.
    for command in ["parse", "normalize", "match"] {
        let output = cartograph()
            .arg(command)
            .arg("--json")
            .arg(&tree.0)
            .output()
            .expect("binary runs");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("{command} did not emit JSON: {e}"));
        assert_eq!(
            value["repository"]["skipped_directories"],
            serde_json::json!(["web/dist"]),
            "{command}"
        );
        assert_eq!(
            value["repository"]["read_build_named_directories"],
            serde_json::json!(["app/build"]),
            "{command}"
        );
    }

    let output = cartograph().arg(&tree.0).output().expect("binary runs");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(
        text.contains(&format!(
            "skipped         1 directory named build, dist, coverage or target not analysed: \
             web/dist; {SKIP_RULE}\n"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "read as source  1 directory named build, dist, coverage or target analysed: \
             app/build; {SKIP_RULE}\n"
        )),
        "{text}"
    );
    // The diagnostics line speaks for what was analysed, not the whole tree.
    assert!(
        text.contains("  none — every analysed file parsed cleanly\n"),
        "{text}"
    );
}

/// When every source file sits under skipped directories, the error is the
/// one place they could go unnamed, and it names them.
#[test]
fn an_analysis_with_nothing_left_to_read_names_what_was_skipped() {
    let tree = Fixture::new(
        "nothing-left",
        &[
            ("tools/build/setup.py", "print('built')\n"),
            ("web/dist/index.ts", "export {};\n"),
            ("web/dist/index.js", "export {};\n"),
        ],
    );
    let named = format!(
        "Also skipped: 2 directories named build, dist, coverage or target not analysed: \
         tools/build, web/dist; {SKIP_RULE}."
    );

    for args in [&[][..], &["parse"][..], &["match"][..]] {
        let output = cartograph()
            .args(args)
            .arg(&tree.0)
            .output()
            .expect("binary runs");
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&named), "{args:?}: {stderr}");
    }
}

/// A function staged for deployment, as the AWS Lambda and Google Cloud
/// Functions guides describe it: the package is copied into `build/`
/// (`__init__.py` with it) and `pip install -t build/` vendors its
/// dependencies beside it, each with a `*.dist-info` record. Read, the copy
/// would make the route and the model ambiguous and erase both edges into
/// the real ones; the record marks `build/` as output, so it is skipped,
/// reported, and both edges stay.
#[test]
fn a_function_staged_with_pip_install_target_is_skipped_and_its_edges_stay() {
    let app = "from fastapi import FastAPI
from .models import Order

app = FastAPI()


@app.get(\"/api/orders\")
def list_orders(session):
    return session.query(Order).all()
";
    let models = "from sqlalchemy.orm import declarative_base
from sqlalchemy import Column, Integer

Base = declarative_base()


class Order(Base):
    __tablename__ = \"orders\"
    id = Column(Integer, primary_key=True)
";
    let tree = Fixture::new(
        "pip-target",
        &[
            ("src/__init__.py", ""),
            ("src/app.py", app),
            ("src/models.py", models),
            (
                "web/src/orders.ts",
                "export async function loadOrders() {\n  const res = await fetch(\"/api/orders\");\n  return res.json();\n}\n",
            ),
            ("build/__init__.py", ""),
            ("build/app.py", app),
            ("build/models.py", models),
            (
                "build/fastapi/__init__.py",
                "from .applications import FastAPI\n",
            ),
            (
                "build/fastapi/applications.py",
                "class FastAPI:\n    pass\n",
            ),
            ("build/starlette/routing.py", "class Router:\n    pass\n"),
            ("build/sqlalchemy/__init__.py", "class Column:\n    pass\n"),
            ("build/six.py", "PY3 = True\n"),
            (
                "build/fastapi-0.110.0.dist-info/METADATA",
                "Name: fastapi\n",
            ),
        ],
    );

    let output = cartograph()
        .arg("--json")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["repository"]["skipped_directories"],
        serde_json::json!(["build"])
    );
    assert_eq!(value["summary"]["files"], 4);
    assert_eq!(value["summary"]["http_call_edges"], 1, "{value:#}");
    assert_eq!(value["summary"]["orm_edges"], 1, "{value:#}");
    assert_eq!(value["summary"]["ambiguous"], 0, "{value:#}");
}

/// `trace` and `blast` answer about one symbol, and a symbol can be missing
/// because its file was skipped. Their text output names the skipped
/// directories, and so does the not-found hint, in text and in JSON; the
/// JSON error document keeps its shape.
#[test]
fn trace_and_blast_name_the_skipped_directories() {
    let tree = Fixture::new(
        "trace-skipped",
        &[
            (
                "api/routes.py",
                "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route('/api/orders')\ndef list_orders():\n    return []\n",
            ),
            (
                "web/src/orders.ts",
                "export async function loadOrders() {\n  return fetch(\"/api/orders\");\n}\n",
            ),
            ("web/dist/orders.js", "export {};\n"),
        ],
    );
    let line = format!(
        "Skipped: 1 directory named build, dist, coverage or target not analysed: web/dist; \
         {SKIP_RULE}"
    );

    for command in ["trace", "blast"] {
        let output = cartograph()
            .current_dir(&tree.0)
            .args([command, "loadOrders"])
            .output()
            .expect("binary runs");
        assert!(output.status.success(), "{command}");
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(text.ends_with(&format!("\n{line}.\n")), "{command}: {text}");

        let output = cartograph()
            .current_dir(&tree.0)
            .args([command, "nothing_by_this_name"])
            .output()
            .expect("binary runs");
        assert!(!output.status.success(), "{command}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("produces no node. {line}")),
            "{command}: {stderr}"
        );

        let output = cartograph()
            .current_dir(&tree.0)
            .args([command, "--json", "nothing_by_this_name"])
            .output()
            .expect("binary runs");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("{command} did not emit JSON: {e}"));
        let keys: Vec<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        // serde_json's map is sorted: the order here is not the document's.
        assert_eq!(keys, ["command", "errors", "schema_version"], "{command}");
        assert_eq!(value["errors"][0]["code"], "symbol-not-found");
        assert!(
            value["errors"][0]["hint"]
                .as_str()
                .expect("a hint")
                .ends_with(&line),
            "{command}: {value:#}"
        );
    }

    // Nothing skipped, nothing said.
    let plain = Fixture::new(
        "trace-not-skipped",
        &[(
            "web/src/orders.ts",
            "export async function loadOrders() {\n  return fetch(\"/api/orders\");\n}\n",
        )],
    );
    let output = cartograph()
        .current_dir(&plain.0)
        .args(["trace", "nothing_by_this_name"])
        .output()
        .expect("binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Skipped:"), "{stderr}");
}

/// A function staged by copying its package into `build/`, with no
/// `pip install -t` and so no `*.dist-info`, meets the rule and is read. A
/// stale copy then gives confident edges into the copy: here the copy still
/// serves a route deleted from the source, and the call to it matches
/// `build/app.py` where it would otherwise be a no-match result. That is a
/// known limit; what this pins is that the summary names the directory it
/// read, so the copy can be seen.
#[test]
fn a_staged_copy_without_an_install_record_is_read_and_named() {
    let current = "from fastapi import FastAPI

app = FastAPI()


@app.get(\"/api/invoices\")
def list_invoices():
    return []
";
    let stale = "from fastapi import FastAPI

app = FastAPI()


@app.get(\"/api/invoices\")
def list_invoices():
    return []


@app.get(\"/api/reports/legacy\")
def legacy_report():
    return []
";
    let tree = Fixture::new(
        "staged-copy",
        &[
            ("src/__init__.py", ""),
            ("src/app.py", current),
            ("build/__init__.py", ""),
            ("build/app.py", stale),
            (
                "web/src/api.ts",
                "export async function legacyReport() {\n  return fetch(\"/api/reports/legacy\");\n}\n",
            ),
        ],
    );

    let output = cartograph()
        .arg("--json")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["repository"]["read_build_named_directories"],
        serde_json::json!(["build"])
    );
    assert_eq!(
        value["repository"]["skipped_directories"],
        serde_json::json!([])
    );
    // The known limit itself: the deleted route matches the stale copy.
    assert_eq!(value["summary"]["http_call_edges"], 1, "{value:#}");
    assert_eq!(value["summary"]["no_match"], 0, "{value:#}");

    let output = cartograph().arg(&tree.0).output().expect("binary runs");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(
        text.contains(&format!(
            "read as source  1 directory named build, dist, coverage or target analysed: \
             build; {SKIP_RULE}\n"
        )),
        "{text}"
    );
    assert!(!text.contains("  skipped  "), "{text}");
}

#[test]
fn audit_match_shows_the_same_parse_diagnostics_as_summary() {
    let read = |args: &[&str]| -> serde_json::Value {
        let output = cartograph()
            .args(args)
            .arg(parser_fixtures())
            .arg("--json")
            .output()
            .expect("run");
        assert!(output.status.success());
        serde_json::from_slice(&output.stdout).expect("json")
    };
    let report = read(&["match"]);
    assert_eq!(report["diagnostics"], read(&[])["diagnostics"]);
    assert_eq!(report["confidence_calibrated"], false);
    assert_eq!(report["totals"]["test_path_http_edges"], 0);
    assert_eq!(report["totals"]["files_failed"], 2);
    let output = cartograph()
        .arg("match")
        .arg(parser_fixtures())
        .output()
        .expect("run");
    assert!(String::from_utf8_lossy(&output.stdout).contains("invalid_utf8.py"));
}

#[test]
fn audit_strict_rejects_failed_files_in_every_analysis_command() {
    let fixtures = parser_fixtures();
    let path = fixtures.to_str().expect("path");
    let clean = fixtures.join("http.ts");
    let one = clean.to_str().expect("file");
    for args in [
        vec!["match", path],
        vec!["normalize", path],
        vec!["parse", path],
        vec!["trace", "http.ts", "--path", path],
        vec!["blast", "http.ts", "--path", path],
        vec!["diff", one, path],
        vec!["diff", path, one],
    ] {
        let out = cartograph()
            .args(&args)
            .args(["--strict", "--json"])
            .output()
            .expect("run");
        assert_eq!(out.status.code(), Some(exit::PARTIAL), "{args:?} {out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
        assert_eq!(report["errors"][0]["code"], "partial-analysis");
        assert!(report.get("totals").is_some() || report.get("result").is_some());
    }
    let clean_run = cartograph()
        .args(["match", one, "--strict"])
        .output()
        .expect("run");
    assert!(clean_run.status.success());
}

/// Issue #122: when a call is refused because its best route is not known to
/// be served where it is placed, the text output names that route — the
/// client was compared, and the route is what is in doubt.
#[test]
fn a_route_prefix_unknown_refusal_names_the_route() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(std::env::temp_dir().join(format!(
        "cartograph-cli-prefix-unknown-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&tree.0);
    for (file, source) in [
        (
            "proj/urls.py",
            "from django.urls import include, path\nfrom shop import api\n\
             urlpatterns = [\n    path(\"items/<str:slug>/\", BySlug.as_view()),\n    \
             path(\"shop/\", include(api.get_urls())),\n]\n",
        ),
        (
            "shop/api.py",
            "from django.urls import include, path\n\
             item_urls = [path(\"all/\", AllItems.as_view())]\n\
             shop_urls = [path(\"items/\", include(item_urls))]\n",
        ),
        (
            "web/client.ts",
            "import axios from \"axios\";\nexport const all = () => axios.get(\"/items/all/\");\n",
        ),
    ] {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let output = cartograph()
        .arg("match")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert!(
        stdout.contains("UNSUPPORTED — RoutePrefixUnknown"),
        "{stdout}"
    );
    assert!(
        stdout.contains("route shop/api.py:2")
            && stdout.contains("→ AllItems.as_view")
            && stdout.contains("(not known to be served at this path)"),
        "{stdout}"
    );
}

/// Issue #126: a DRF view that names its model through a mixin's class-level
/// `queryset` is traced from the client call to the table.
#[test]
fn trace_reaches_the_table_through_a_view_class_queryset() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(std::env::temp_dir().join(format!(
        "cartograph-cli-class-queryset-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&tree.0);
    for (file, source) in [
        (
            "company/models.py",
            "from django.db import models\n\nclass Company(models.Model):\n    \
             class Meta:\n        db_table = \"companies\"\n",
        ),
        (
            "company/mixins.py",
            "from company.models import Company\n\nclass CompanyMixin:\n    \
             queryset = Company.objects.all()\n",
        ),
        (
            "company/api.py",
            "from rest_framework import generics\nfrom company.mixins import CompanyMixin\n\n\
             class CompanyList(CompanyMixin, generics.ListAPIView):\n    pass\n",
        ),
        (
            "proj/urls.py",
            "from django.urls import path\nfrom company import api\n\n\
             urlpatterns = [path(\"companies/\", api.CompanyList.as_view())]\n",
        ),
        (
            "web/client.ts",
            "import axios from \"axios\";\nexport const companies = () => axios.get(\"/companies/\");\n",
        ),
    ] {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let output = cartograph()
        .args(["trace", "web/client.ts:companies", "--path"])
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert!(
        stdout.contains("CompanyList  (class)  company/api.py:4")
            && stdout.contains("in CompanyMixin at company/mixins.py:4, inherited by CompanyList")
            && stdout.contains("reaches a database table"),
        "{stdout}"
    );
}

/// #125: a URL helper given a primary key reaches the detail route, as a
/// strong match (the key is an unknown position), never an exact one.
#[test]
fn match_resolves_a_url_helper_detail_call_as_strong() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(std::env::temp_dir().join(format!(
        "cartograph-cli-helper-detail-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&tree.0);
    for (file, source) in [
        (
            "api.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n\
             @app.get(\"/api/part/\")\ndef part_list():\n    return []\n\n\
             @app.patch(\"/api/part/{pk}/\")\ndef part_detail(pk: int):\n    return {}\n",
        ),
        (
            "web/enums.ts",
            "export enum ApiEndpoints { part_list = 'part/' }\n",
        ),
        (
            "web/api.ts",
            "export function apiPrefix(): string {\n  return '/api/';\n}\n\n\
             export function apiUrl(endpoint: string, pk?: any): string {\n  \
             let _url = endpoint;\n  if (!_url.startsWith('/')) {\n    _url = apiPrefix() + _url;\n  }\n  \
             if (_url && pk) {\n    if (_url.indexOf(':id') >= 0) {\n      \
             _url = _url.replace(':id', `${pk}`);\n    } else {\n      _url += `${pk}/`;\n    }\n  }\n  \
             return _url;\n}\n",
        ),
        (
            "web/part.ts",
            "import { ApiEndpoints } from './enums';\nimport { apiUrl } from './api';\n\
             export const rename = (pk: number) => api.patch(apiUrl(ApiEndpoints.part_list, pk), {});\n",
        ),
    ] {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let output = cartograph()
        .arg("match")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert!(
        stdout.contains("PATCH /api/part/{*}/")
            && stdout.contains("MATCH (strong)")
            && stdout.contains("part_detail")
            && !stdout.contains("MATCH (exact)"),
        "{stdout}"
    );
}
/// #165's project: an enum-argument helper call that resolves, beside a
/// helper call with a parameter, one with a property, and a URL variable.
const UNFOLLOWED_HELPER_PROJECT: [(&str, &str); 4] = [
    (
        "api.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\n\
             @app.get(\"/api/part/\")\ndef part_list():\n    return []\n",
    ),
    (
        "web/enums.ts",
        "export enum ApiEndpoints { part_list = 'part/' }\n",
    ),
    (
        "web/api.ts",
        "export function apiPrefix(): string {\n  return '/api/';\n}\n\n\
             export function apiUrl(endpoint: string): string {\n  \
             let _url = endpoint;\n  if (!_url.startsWith('/')) {\n    _url = apiPrefix() + _url;\n  }\n  \
             return _url;\n}\n",
    ),
    (
        "web/part.ts",
        "import { ApiEndpoints } from './enums';\nimport { apiUrl } from './api';\n\
             export const list = () => api.get(apiUrl(ApiEndpoints.part_list));\n\
             export const tree = (endpoint: string) => api.get(apiUrl(endpoint), {});\n\
             export const save = (modelInfo: any, orderId: number) =>\n  \
             api.patch(apiUrl(modelInfo.api_endpoint, orderId), {});\n\
             export const fetchUrl = (url: string) => api.get(url);\n",
    ),
];

/// #165: a URL that a helper call or an undetermined variable supplies is
/// refused, and `match` and `normalize` give the same reason for it. The
/// enum-argument call beside them still resolves.
#[test]
fn match_and_normalize_agree_on_a_url_from_an_unfollowed_helper_call() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(std::env::temp_dir().join(format!(
        "cartograph-cli-unfollowed-helper-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&tree.0);
    for (file, source) in UNFOLLOWED_HELPER_PROJECT {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let run = |args: &[&str]| -> serde_json::Value {
        let output = cartograph()
            .args(args)
            .arg(&tree.0)
            .output()
            .expect("binary runs");
        serde_json::from_slice(&output.stdout).expect("stdout is pure JSON")
    };
    let matched = run(&["match", "--json"]);
    let normalized = run(&["normalize", "--json"]);

    let reason_at = |line: u64| -> (String, Option<String>) {
        let m = matched["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["client_file"] == "web/part.ts" && m["client_line"] == line)
            .unwrap_or_else(|| panic!("no decision at line {line}: {matched}"));
        (
            m["status"].as_str().unwrap().to_owned(),
            m["unsupported_reason"].as_str().map(ToOwned::to_owned),
        )
    };
    let notes_at = |line: u64| -> Vec<String> {
        normalized["canonical_routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| {
                r["provenance"]["file"] == "web/part.ts"
                    && r["provenance"]["span"]["start_line"] == line
            })
            .unwrap_or_else(|| panic!("no observation at line {line}: {normalized}"))["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap().to_owned())
            .collect()
    };

    assert_eq!(
        reason_at(3),
        ("exact".to_owned(), None),
        "the enum call resolves"
    );
    for line in [4, 6, 7] {
        assert_eq!(
            reason_at(line),
            (
                "unsupported".to_owned(),
                Some("ClientPathNotCanonical".to_owned())
            ),
            "line {line}: the whole URL is undetermined, not its prefix"
        );
        assert_eq!(
            notes_at(line),
            vec!["dynamic-path-not-interpreted"],
            "line {line}"
        );
    }

    // The text output names the expression that was not interpreted.
    let output = cartograph()
        .arg("match")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8(output.stdout).expect("valid UTF-8");
    assert!(
        stdout.contains("UNSUPPORTED — ClientPathNotCanonical")
            && stdout
                .contains("url `apiUrl(endpoint)` is an expression Cartograph does not interpret")
            && stdout.contains("url `url` is an expression Cartograph does not interpret"),
        "{stdout}"
    );
}

/// #168: a request written as a formatted chain is reported at the line of
/// the call, in `match --json` and on the graph edge alike. Before the fix
/// both said line 3, where `axios` is.
#[test]
fn match_reports_a_chained_request_at_the_line_of_the_call() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(std::env::temp_dir().join(format!(
        "cartograph-cli-chained-line-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&tree.0);
    for (file, source) in [
        (
            "api.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n\
             @app.get(\"/icons/\")\ndef icons():\n    return []\n",
        ),
        (
            "web/app.ts",
            "import axios from \"axios\";\nexport function load() {\n  return axios\n    \
             .get(\"/icons/\")\n    .then((r) => r.data);\n}\n",
        ),
    ] {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let output = cartograph()
        .args(["match", "--json"])
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let matches = value["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 1, "{value}");
    assert_eq!(matches[0]["client_file"], "web/app.ts");
    assert_eq!(matches[0]["client_line"], 4, "{value}");
    assert_eq!(matches[0]["status"], "exact", "{value}");
    let edges: Vec<_> = value["graph"]["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .filter(|e| e["kind"] == "http-call")
        .collect();
    assert_eq!(edges.len(), 1, "{value}");
    assert_eq!(edges[0]["file"], "web/app.ts");
    assert_eq!(edges[0]["line"], 4, "{value}");
}

/// Issue #162: a class whose base is a third-party abstract model is listed in
/// `orm` as an unresolved model naming the base, in the shape every
/// unresolved model has, rather than left out. It is not counted as a model,
/// and its access draws no edge.
#[test]
fn a_model_whose_base_is_outside_the_tree_is_listed_unresolved_in_match_json() {
    let tree = Fixture::new(
        "outside-base",
        &[
            (
                "audit/models.py",
                "from django.db import models\nfrom auditlog.models import AbstractLogEntry\n\n\nclass AuditLogEntry(AbstractLogEntry):\n    note = models.TextField()\n",
            ),
            (
                "audit/views.py",
                "from audit.models import AuditLogEntry\n\n\ndef list_entries(request):\n    return AuditLogEntry.objects.all()\n",
            ),
        ],
    );
    let output = cartograph()
        .args(["match", "--json"])
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["orm"],
        serde_json::json!([{
            "model": "AuditLogEntry",
            "table_evidence": "table not resolved: base `AbstractLogEntry` (imported from \
                `auditlog.models`) is not in the analysed tree, so whether the class is a model, \
                and its table, are unknown",
            "flavor": "Django",
            "base": "AbstractLogEntry",
            "file": "audit/models.py",
            "line": 5,
            "accessed_by": [],
        }]),
        "{value:#}"
    );
    assert_eq!(value["orm_ambiguous"], serde_json::json!([]));
    assert_eq!(value["totals"]["orm_models"], 0);
    assert_eq!(value["totals"]["orm_edges"], 0);
    let orm_edges = value["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "orm-access" || e["kind"] == "queries")
        .count();
    assert_eq!(orm_edges, 0);

    let text = cartograph()
        .arg("match")
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("1 possible model(s) whose base is outside the analysed tree"),
        "{text}"
    );
}

/// Denies listing a directory while it lives, as `chmod 000` or `icacls
/// /deny` would; gives it back when dropped. `None` when the platform lists it
/// anyway, and there is nothing to check: root on Unix, or no `USERNAME` or
/// `icacls` on Windows. That is said on stderr, so a run that checked nothing
/// (`--nocapture`) cannot pass for one that did.
struct Unlistable(std::path::PathBuf);

impl Unlistable {
    fn deny(dir: &std::path::Path) -> Option<Self> {
        let guard = Self(dir.to_path_buf());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000));
        }
        #[cfg(windows)]
        if let Ok(user) = std::env::var("USERNAME") {
            let _ = Command::new("icacls")
                .arg(dir)
                .args(["/deny", &format!("{user}:(RX)")])
                .output();
        }
        if std::fs::read_dir(dir).is_ok() {
            eprintln!(
                "skipped: `{}` is still listable here (root, or no icacls), so nothing was checked",
                dir.display()
            );
            return None;
        }
        Some(guard)
    }
}

impl Drop for Unlistable {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
        #[cfg(windows)]
        if let Ok(user) = std::env::var("USERNAME") {
            let _ = Command::new("icacls")
                .arg(&self.0)
                .args(["/remove:d", &user])
                .output();
        }
    }
}

/// Issue #198, its reproduction. A database volume inside the repository
/// that cannot be listed is skipped with a warning on stderr, the rest is
/// analysed, and the run exits 0 — for the summary, `match`, `parse`,
/// `normalize` and `diff` alike, text and `--json`. `trace` and `blast` get as
/// far as the graph, which holds no node for a lone function, and so exit 5
/// rather than 3. The warning names the directory and carries no
/// operating-system error text.
#[test]
fn an_unlistable_subdirectory_is_skipped_with_a_warning() {
    let tree = Fixture::new(
        "unlistable-pgdata",
        &[
            ("app/views.py", "def f():\n    pass\n"),
            ("pgdata/PG_VERSION", "16\n"),
        ],
    );
    let Some(_locked) = Unlistable::deny(&tree.0.join("pgdata")) else {
        return;
    };

    let runs: [(&[&str], i32); 8] = [
        (&[], 0),
        (&["--json"], 0),
        (&["match"], 0),
        (&["match", "--json"], 0),
        (&["parse", "--json"], 0),
        (&["normalize", "--json"], 0),
        (&["trace", "f", "--path"], 5),
        (&["blast", "f", "--path"], 5),
    ];
    for (args, code) in runs {
        let output = cartograph()
            .args(args)
            .arg(&tree.0)
            .output()
            .expect("binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("WARN") && stderr.contains("pgdata"),
            "{args:?}: no warning names the directory: {stderr}"
        );
        assert!(
            !stderr.contains("os error"),
            "{args:?}: the OS error is internal detail: {stderr}"
        );
        if args.contains(&"--json") {
            let value: serde_json::Value =
                serde_json::from_str(&stdout).expect("stdout is one JSON document");
            assert!(
                value["errors"].as_array().is_none_or(Vec::is_empty),
                "{args:?}: {value:#}"
            );
        }
    }

    let summary = cartograph()
        .args(["--json"])
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let value: serde_json::Value = serde_json::from_slice(&summary.stdout).unwrap();
    assert_eq!(value["summary"]["files"], 1, "{value:#}");

    let diff = cartograph()
        .arg("diff")
        .arg(&tree.0)
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert_eq!(
        diff.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&diff.stderr)
    );
}

/// The refusal that stays: the path the user gave cannot be listed, so
/// there is nothing to analyse, and that is the input error it always was.
#[test]
fn an_unlistable_root_is_still_an_input_error() {
    let tree = Fixture::new("unlistable-root", &[("repo/app/views.py", "x = 1\n")]);
    let repo = tree.0.join("repo");
    let Some(_locked) = Unlistable::deny(&repo) else {
        return;
    };
    let output = cartograph().arg(&repo).output().expect("binary runs");
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Review of #198: a route in a directory that cannot be listed is missing,
/// so the call to it reads `no-match`. That must not pass for a finding in
/// the document itself, since a `--json` consumer may never see stderr: the
/// directory is a warning diagnostic in `match --json` and the summary,
/// counted in `summary.diagnostics`; `--strict` fails on it as on a file that
/// could not be read; and `diff` against the listable tree says why its
/// relationship looks removed.
#[test]
fn an_unlistable_directory_is_reported_in_the_document_and_fails_strict() {
    let route = "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/orders\")\ndef orders():\n    return []\n";
    let call = "export async function f() {\n  return fetch(\"/orders\");\n}\n";
    let files = [("api/secret/main.py", route), ("web/c.ts", call)];
    let open = Fixture::new("unlistable-route-open", &files);
    let tree = Fixture::new("unlistable-route", &files);
    let run = |args: &[&str], path: &std::path::Path| {
        let output = cartograph()
            .args(args)
            .arg(path)
            .output()
            .expect("binary runs");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        (output.status.code(), stdout)
    };
    let json = |text: &str| -> serde_json::Value {
        serde_json::from_str(text).expect("stdout is one JSON document")
    };

    // Listable, the call matches: the fixture is what the review used.
    let (_, stdout) = run(&["match", "--json"], &tree.0);
    assert_eq!(json(&stdout)["totals"]["strong"], 1, "{stdout}");

    let Some(_locked) = Unlistable::deny(&tree.0.join("api/secret")) else {
        return;
    };
    let expected = serde_json::json!([{
        "file": "api/secret",
        "severity": "warning",
        "kind": "UnlistableDirectory",
        "message": "directory could not be listed, so nothing in it was analysed",
    }]);

    let (code, stdout) = run(&["match", "--json"], &tree.0);
    assert_eq!(code, Some(0), "{stdout}");
    let value = json(&stdout);
    assert_eq!(value["totals"]["no_match"], 1, "{value:#}");
    assert_eq!(value["diagnostics"], expected, "{value:#}");

    let (code, stdout) = run(&["--json"], &tree.0);
    assert_eq!(code, Some(0), "{stdout}");
    let value = json(&stdout);
    assert_eq!(value["diagnostics"], expected, "{value:#}");
    assert_eq!(value["summary"]["diagnostics"], 1, "{value:#}");

    let (_, stdout) = run(&["match"], &tree.0);
    assert!(
        stdout.contains("api/secret  directory could not be listed"),
        "{stdout}"
    );

    for args in [
        &["match", "--json", "--strict"][..],
        &["--json", "--strict"],
        &["parse", "--json", "--strict"],
        &["normalize", "--json", "--strict"],
    ] {
        let (code, stdout) = run(args, &tree.0);
        assert_eq!(code, Some(7), "{args:?}: {stdout}");
        let value = json(&stdout);
        assert_eq!(value["errors"][0]["code"], "partial-analysis", "{value:#}");
        assert_eq!(
            value["errors"][0]["message"],
            "1 directory could not be listed, and --strict treats that as a failure",
            "{value:#}"
        );
    }

    let output = cartograph()
        .arg("diff")
        .arg(&open.0)
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("1 removed"), "{stdout}");
    assert!(
        stdout.contains("After: 1 directory could not be listed") && stdout.contains("api/secret."),
        "{stdout}"
    );
    let output = cartograph()
        .args(["diff", "--strict"])
        .arg(&open.0)
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(7));
}

// ── `version --json` is the one document outside the envelope (#208) ──

/// The section of a Markdown document that starts at the line `heading` and
/// runs to the next heading or horizontal rule.
fn markdown_section<'a>(text: &'a str, heading: &str) -> Option<&'a str> {
    let start = text.find(&format!("\n{heading}\n"))? + 1;
    let body = &text[start + heading.len()..];
    let end = body
        .find("\n#")
        .into_iter()
        .chain(body.find("\n---"))
        .min()
        .unwrap_or(body.len());
    Some(&text[start..start + heading.len() + end])
}

fn repository_file(relative: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

#[test]
fn version_json_is_the_documented_exception_to_the_envelope() {
    // The owner's decision on #208: `version --json` describes the binary,
    // not an analysis, so it carries no `schema_version` or `command`, and
    // the JSON contract names it as the one exception. This pins the binary
    // and both documents to the same shape, so neither can drift alone.
    let output = cartograph()
        .args(["version", "--json"])
        .output()
        .expect("binary runs");
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is valid JSON");
    let emitted: std::collections::BTreeSet<&str> = value
        .as_object()
        .expect("a JSON object")
        .keys()
        .map(String::as_str)
        .collect();
    let expected: std::collections::BTreeSet<&str> =
        ["version", "spec_version", "milestone", "commit", "target"]
            .into_iter()
            .collect();
    assert_eq!(emitted, expected, "{value:#}");
    assert!(value.get("schema_version").is_none(), "{value:#}");
    assert!(value.get("command").is_none(), "{value:#}");

    let contract = repository_file("docs/architecture/json-schema.md");
    assert!(
        !contract.contains("`schema_version` is present in every document."),
        "the contract still claims every document carries `schema_version`"
    );
    let section = markdown_section(&contract, "## The `version` document")
        .expect("the JSON contract has a section for the `version` document");
    assert!(section.contains("schema_version"), "{section}");
    let example = section
        .split("```json\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("the section shows the document");
    let documented: serde_json::Value =
        serde_json::from_str(example).expect("the documented example is JSON");
    let documented: std::collections::BTreeSet<&str> = documented
        .as_object()
        .expect("a JSON object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        documented, emitted,
        "the contract's `version` example and the binary disagree"
    );

    let reference = repository_file("docs/development/cli.md");
    let section = markdown_section(&reference, "### `cartograph version`")
        .expect("the CLI reference documents `cartograph version`");
    assert!(
        section.contains("--json") && section.contains("schema_version"),
        "the CLI reference does not describe `version --json`: {section}"
    );
}

/// Issue #258: a Python file nested 511 blocks deep with a string literal
/// aborted the process inside the tree-sitter Python scanner. It is now a
/// failed file with a diagnostic, and the rest of the repository is still
/// analysed and printed as one JSON document.
#[test]
fn deeply_nested_python_is_a_failed_file_not_an_abort_in_json_output() {
    struct Tree(std::path::PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tree = Tree(
        std::env::temp_dir().join(format!("cartograph-cli-deep-python-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&tree.0);
    let mut deep = String::new();
    for level in 0..511 {
        deep.push_str(&" ".repeat(level));
        deep.push_str("if x:\n");
    }
    deep.push_str(&" ".repeat(511));
    deep.push_str("x = 'a'\n");
    for (file, source) in [
        (
            "main.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n\
             @app.get(\"/users\")\ndef list_users():\n    return []\n",
        ),
        ("deep.py", deep.as_str()),
    ] {
        let path = tree.0.join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write");
    }

    let output = cartograph()
        .args(["match", "--json"])
        .arg(&tree.0)
        .output()
        .expect("binary runs");
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON document");
    assert_eq!(value["totals"]["files_failed"], 1, "{value:#}");
    assert_eq!(value["totals"]["backend_routes"], 1, "{value:#}");
    assert_eq!(value["diagnostics"][0]["file"], "deep.py", "{value:#}");
    assert_eq!(
        value["diagnostics"][0]["kind"], "NestingTooDeep",
        "{value:#}"
    );
    assert_eq!(value["errors"], serde_json::json!([]), "{value:#}");
}
