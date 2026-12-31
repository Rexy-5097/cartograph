//! Conformance of `--json` output to the published schema.
//!
//! # Why the schema is executed rather than described
//!
//! `docs/architecture/cartograph-output-1.3.schema.json` is the contract a
//! future MCP server, editor plugin or CI integration will be written against.
//! A schema file that nothing checks is a wish, and it drifts from the code the
//! first time a field is renamed. These tests load that exact file and validate
//! real command output against it, so the document and the program cannot
//! disagree without a test failing.
//!
//! # Why the validator is written here
//!
//! It supports the subset the schema actually uses — `type`, `required`,
//! `enum`, `const`, `properties`, `items`, `minimum`, `maximum`, `minLength` —
//! in about a hundred lines. A general JSON Schema implementation would be a
//! new dependency in service of one file, which the project's dependency rule
//! declines (PART 22). If the schema ever needs a construct this does not
//! support, `unsupported_keywords_are_not_silently_ignored` fails rather than
//! letting the validation quietly become a no-op.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-parser/tests/fixtures")
}

/// A tree every file of which parses, so a `diff` over it carries no
/// `result.parsing` and declares what it did before #179.
fn clean_tree() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/blast")
}

fn schema() -> Value {
    schema_version_file("1.3")
}

/// The published schema for one version. A document is validated against the
/// file for the version it declares: 1.4 is what `--exclude-tests` produces.
fn schema_version_file(version: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!(
            "docs/architecture/cartograph-output-{version}.schema.json"
        ));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&text).expect("the published schema is valid JSON")
}

/// The keywords the validator below understands.
const SUPPORTED: [&str; 16] = [
    "$schema",
    "$id",
    "title",
    "description",
    "type",
    "required",
    "enum",
    "const",
    "properties",
    "items",
    "minimum",
    "maximum",
    "minLength",
    "minItems",
    "oneOf",
    "additionalProperties",
];

/// Validates `value` against `schema`, collecting every violation.
fn validate(value: &Value, schema: &Value, path: &str, problems: &mut Vec<String>) {
    let Some(object) = schema.as_object() else {
        return;
    };

    if let Some(expected) = object.get("type").and_then(Value::as_str) {
        let ok = match expected {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            other => {
                problems.push(format!("{path}: schema uses unknown type `{other}`"));
                true
            }
        };
        if !ok {
            problems.push(format!("{path}: expected {expected}, found {value}"));
            return;
        }
    }

    if let Some(expected) = object.get("const") {
        if value != expected {
            problems.push(format!("{path}: expected const {expected}, found {value}"));
        }
    }

    if let Some(Value::Array(allowed)) = object.get("enum") {
        if !allowed.contains(value) {
            problems.push(format!("{path}: {value} is not one of {allowed:?}"));
        }
    }

    if let (Some(minimum), Some(actual)) = (
        object.get("minimum").and_then(Value::as_f64),
        value.as_f64(),
    ) {
        if actual < minimum {
            problems.push(format!("{path}: {actual} is below minimum {minimum}"));
        }
    }
    if let (Some(maximum), Some(actual)) = (
        object.get("maximum").and_then(Value::as_f64),
        value.as_f64(),
    ) {
        if actual > maximum {
            problems.push(format!("{path}: {actual} is above maximum {maximum}"));
        }
    }
    if let (Some(minimum), Some(actual)) = (
        object.get("minLength").and_then(Value::as_u64),
        value.as_str(),
    ) {
        if (actual.len() as u64) < minimum {
            problems.push(format!("{path}: string shorter than {minimum}"));
        }
    }
    // Implemented rather than dropped from the schema: 1.2 states that a
    // reported change must name at least one differing field, and a validator
    // that ignored the keyword would make that promise unchecked.
    if let (Some(minimum), Some(actual)) = (
        object.get("minItems").and_then(Value::as_u64),
        value.as_array(),
    ) {
        if (actual.len() as u64) < minimum {
            problems.push(format!("{path}: fewer than {minimum} items"));
        }
    }

    if let Some(Value::Array(required)) = object.get("required") {
        for name in required.iter().filter_map(Value::as_str) {
            if value.get(name).is_none() {
                problems.push(format!("{path}: missing required field `{name}`"));
            }
        }
    }

    if let Some(Value::Object(properties)) = object.get("properties") {
        for (name, sub) in properties {
            if let Some(child) = value.get(name) {
                validate(child, sub, &format!("{path}.{name}"), problems);
            }
        }
    }

    if let (Some(items), Some(array)) = (object.get("items"), value.as_array()) {
        for (index, element) in array.iter().enumerate() {
            validate(element, items, &format!("{path}[{index}]"), problems);
        }
    }

    check_additional_properties(value, object, path, problems);
    check_one_of(value, object, path, problems);
}

/// `additionalProperties: false` — every field present must be declared.
///
/// Without this, a payload could grow a field the contract never promised and
/// still "conform".
fn check_additional_properties(
    value: &Value,
    schema: &serde_json::Map<String, Value>,
    path: &str,
    problems: &mut Vec<String>,
) {
    if schema.get("additionalProperties") != Some(&Value::Bool(false)) {
        return;
    }
    if let (Some(Value::Object(declared)), Some(actual)) =
        (schema.get("properties"), value.as_object())
    {
        for name in actual.keys() {
            if !declared.contains_key(name) {
                problems.push(format!("{path}: undeclared field `{name}`"));
            }
        }
    }
}

/// `oneOf` — exactly one branch must accept the value.
///
/// Branches are tried against a scratch list so a failing alternative does not
/// report itself as a problem with the document; only the count matters.
fn check_one_of(
    value: &Value,
    schema: &serde_json::Map<String, Value>,
    path: &str,
    problems: &mut Vec<String>,
) {
    let Some(Value::Array(branches)) = schema.get("oneOf") else {
        return;
    };
    let accepted = branches
        .iter()
        .filter(|branch| {
            let mut scratch = Vec::new();
            validate(value, branch, path, &mut scratch);
            scratch.is_empty()
        })
        .count();
    if accepted != 1 {
        problems.push(format!(
            "{path}: matched {accepted} of {} `oneOf` branches, expected exactly 1",
            branches.len()
        ));
    }
}

/// Validates against the schema file for the version the document declares.
/// The parser fixtures hold files that cannot be parsed, so a `diff` over
/// them carries `result.parsing` and declares 1.5 (#179); every other
/// document here declares 1.3, which the per-version tests below pin.
fn assert_conforms(label: &str, document: &Value) {
    let declared = document["schema_version"].as_str().unwrap_or("1.3");
    let mut problems = Vec::new();
    validate(
        document,
        &schema_version_file(declared),
        label,
        &mut problems,
    );
    assert!(
        problems.is_empty(),
        "{label} does not conform to the published schema:\n  {}",
        problems.join("\n  ")
    );
}

fn json_of(args: &[&str]) -> Value {
    let mut command = cartograph();
    for arg in args {
        if *arg == "<fixtures>" {
            command.arg(fixtures());
        } else if *arg == "<clean>" {
            command.arg(clean_tree());
        } else {
            command.arg(arg);
        }
    }
    let output = command.output().expect("binary runs");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "{args:?} did not emit valid JSON: {e}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

// ── the validator itself ────────────────────────────────────────────

#[test]
fn unsupported_keywords_are_not_silently_ignored() {
    // If the schema grows a construct this validator cannot check, every
    // conformance test below would keep passing while checking less. Failing
    // here is how that gets noticed.
    fn walk(node: &Value, path: &str, unsupported: &mut Vec<String>) {
        let Some(object) = node.as_object() else {
            return;
        };
        for (key, child) in object {
            if key == "properties" {
                if let Some(properties) = child.as_object() {
                    for (name, sub) in properties {
                        walk(sub, &format!("{path}.{name}"), unsupported);
                    }
                }
                continue;
            }
            if key == "items" {
                walk(child, &format!("{path}[]"), unsupported);
                continue;
            }
            if key == "oneOf" {
                if let Some(branches) = child.as_array() {
                    for (index, branch) in branches.iter().enumerate() {
                        walk(branch, &format!("{path}.oneOf[{index}]"), unsupported);
                    }
                }
                continue;
            }
            if !SUPPORTED.contains(&key.as_str()) {
                unsupported.push(format!("{path}.{key}"));
            }
        }
    }

    let mut unsupported = Vec::new();
    walk(&schema(), "schema", &mut unsupported);
    walk(&schema_version_file("1.4"), "schema-1.4", &mut unsupported);
    walk(&schema_version_file("1.5"), "schema-1.5", &mut unsupported);
    walk(&schema_version_file("1.6"), "schema-1.6", &mut unsupported);
    walk(&schema_version_file("1.7"), "schema-1.7", &mut unsupported);
    walk(&schema_version_file("1.8"), "schema-1.8", &mut unsupported);
    assert!(
        unsupported.is_empty(),
        "the schema uses keywords the conformance validator does not check, so \
         conformance is weaker than it appears:\n  {}",
        unsupported.join("\n  ")
    );
}

#[test]
fn the_validator_rejects_a_document_that_violates_the_schema() {
    // A validator that never fails proves nothing.
    let mut document = json_of(&["--json", "<fixtures>"]);
    document["schema_version"] = Value::String("99.0".to_owned());

    let mut problems = Vec::new();
    validate(&document, &schema(), "tampered", &mut problems);
    assert!(!problems.is_empty(), "a wrong schema_version was accepted");

    let mut document = json_of(&["--json", "<fixtures>"]);
    document["edges"][0]["confidence"] = Value::from(1.5);
    let mut problems = Vec::new();
    validate(&document, &schema(), "tampered", &mut problems);
    assert!(!problems.is_empty(), "a confidence above 1.0 was accepted");

    let mut document = json_of(&["--json", "<fixtures>"]);
    document["edges"][0]
        .as_object_mut()
        .unwrap()
        .remove("evidence");
    let mut problems = Vec::new();
    validate(&document, &schema(), "tampered", &mut problems);
    assert!(
        !problems.is_empty(),
        "an edge without evidence was accepted"
    );
}

// ── conformance ─────────────────────────────────────────────────────

#[test]
fn the_summary_document_conforms() {
    assert_conforms("summary", &json_of(&["--json", "<fixtures>"]));
}

#[test]
fn the_trace_document_conforms() {
    assert_conforms(
        "trace",
        &json_of(&["trace", "http.ts", "--json", "--path", "<fixtures>"]),
    );
}

/// The 1.1 addition. Also proves the discriminated `result` works: a blast
/// document matches exactly one `oneOf` branch, and the validator now checks
/// that rather than accepting anything shaped roughly right.
#[test]
fn the_blast_document_conforms() {
    assert_conforms(
        "blast",
        &json_of(&["blast", "http.ts", "--json", "--path", "<fixtures>"]),
    );
}

/// The 1.2 addition. A diff document must match exactly one branch, and its
/// `$defs` are exercised by every entry it carries.
#[test]
fn the_diff_document_conforms() {
    assert_conforms(
        "diff",
        &json_of(&["diff", "<fixtures>", "<fixtures>", "--json"]),
    );
}

/// The compatibility promise, checked rather than asserted: a trace document
/// produced today still matches the branch 1.1 defined for it, so adding
/// `diff` (1.2) and the skipped directories (1.3) widened the contract without
/// moving it.
#[test]
fn a_trace_document_still_matches_only_the_trace_branch_under_1_3() {
    let document = json_of(&["trace", "http.ts", "--json", "--path", "<fixtures>"]);
    let result = document.get("result").expect("trace emits a result");

    let schema = schema();
    let branches = schema["properties"]["result"]["oneOf"]
        .as_array()
        .expect("result is a oneOf");
    let accepted: Vec<usize> = branches
        .iter()
        .enumerate()
        .filter(|(_, branch)| {
            let mut problems = Vec::new();
            validate(result, branch, "result", &mut problems);
            problems.is_empty()
        })
        .map(|(index, _)| index)
        .collect();

    assert_eq!(
        accepted,
        vec![0],
        "a trace result must match the trace branch and nothing else"
    );
}

/// The compatibility promise of 1.1: the `trace` branch is the 1.0 shape, so a
/// trace document must still match exactly one branch and never the blast one.
#[test]
fn a_trace_document_does_not_match_the_blast_branch() {
    let document = json_of(&["trace", "http.ts", "--json", "--path", "<fixtures>"]);
    let result = document.get("result").expect("trace emits a result");

    let schema = schema();
    let branches = schema["properties"]["result"]["oneOf"]
        .as_array()
        .expect("result is a oneOf");
    let accepted: Vec<usize> = branches
        .iter()
        .enumerate()
        .filter(|(_, branch)| {
            let mut problems = Vec::new();
            validate(result, branch, "result", &mut problems);
            problems.is_empty()
        })
        .map(|(index, _)| index)
        .collect();

    assert_eq!(
        accepted,
        vec![0],
        "a trace result must match the trace branch and only that one"
    );
}

/// The 1.3 additions, with something in them. The fixtures hold no
/// build-named directory, so every command runs again over a copy that adds
/// one discovery skips and one it reads: each document must still conform,
/// and each must carry both lists.
#[test]
fn every_document_conforms_with_build_named_directories() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).expect("copy directory");
        for entry in std::fs::read_dir(from)
            .expect("fixtures readable")
            .flatten()
        {
            let target = to.join(entry.file_name());
            if entry.file_type().expect("file type").is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).expect("copy file");
            }
        }
    }
    struct Removed(PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let root = Removed(
        std::env::temp_dir().join(format!("cartograph-schema-skipped-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root.0);
    copy(&fixtures(), &root.0);
    std::fs::create_dir_all(root.0.join("web/dist")).expect("dist");
    std::fs::write(root.0.join("web/dist/index.js"), "export {};\n").expect("output");
    std::fs::create_dir_all(root.0.join("extra/build")).expect("build");
    std::fs::write(root.0.join("extra/build/__init__.py"), "").expect("package");
    let tree = root.0.to_str().expect("UTF-8 temp path");

    for (label, args) in [
        ("summary", vec!["--json", tree]),
        ("trace", vec!["trace", "http.ts", "--json", "--path", tree]),
        ("blast", vec!["blast", "http.ts", "--json", "--path", tree]),
        ("diff", vec!["diff", tree, tree, "--json"]),
        ("parse", vec!["parse", "--json", tree]),
        ("normalize", vec!["normalize", "--json", tree]),
        ("match", vec!["match", "--json", tree]),
    ] {
        let document = json_of(&args);
        assert_conforms(label, &document);
        assert_eq!(
            document["repository"]["skipped_directories"],
            serde_json::json!(["web/dist"]),
            "{label}"
        );
        assert_eq!(
            document["repository"]["read_build_named_directories"],
            serde_json::json!(["extra/build"]),
            "{label}"
        );
    }
    let diff = json_of(&["diff", tree, tree, "--json"]);
    assert_eq!(
        diff["result"]["skipped"],
        serde_json::json!({ "before": ["web/dist"], "after": ["web/dist"] })
    );
}

/// The schema states the rule discovery applies, in the words every report
/// uses: a consumer reading the contract learns the same rule a person reading
/// the summary does.
#[test]
fn the_schema_states_the_skip_rule_word_for_word() {
    let rule = cartograph_pipeline::discovery::SKIP_RULE;
    let sentence = format!("{}{}.", rule[..1].to_uppercase(), &rule[1..]);
    let description =
        schema()["properties"]["repository"]["properties"]["skipped_directories"]["description"]
            .as_str()
            .expect("a description")
            .to_owned();
    assert!(description.contains(&sentence), "{description}");
}

#[test]
fn the_error_document_conforms() {
    assert_conforms(
        "error",
        &json_of(&["trace", "NoSuchSymbol", "--json", "--path", "<fixtures>"]),
    );
}

#[test]
fn the_per_stage_documents_carry_the_envelope() {
    for command in ["parse", "normalize", "match"] {
        let document = json_of(&[command, "--json", "<fixtures>"]);
        assert_conforms(command, &document);
        assert_eq!(document["schema_version"], "1.3", "{command}");
        assert_eq!(document["command"], command);
    }
}

#[test]
fn a_real_repository_conforms_too() {
    // The fixture corpus is small and hand-made. A schema that only holds for
    // it would be worth very little, so this runs over the resolver's own
    // multi-file project fixture as well.
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("cartograph-resolver/tests/fixtures/dynamic-project");
    let output = cartograph()
        .arg("--json")
        .arg(&project)
        .output()
        .expect("binary runs");
    let document: Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_conforms("dynamic-project", &document);
    assert!(!document["edges"].as_array().unwrap().is_empty());
}

#[test]
fn every_serialised_edge_carries_the_case_for_believing_it() {
    // The project's founding rule, checked at the serialisation boundary.
    for args in [
        vec!["--json", "<fixtures>"],
        vec!["trace", "http.ts", "--json", "--path", "<fixtures>"],
    ] {
        let document = json_of(&args);
        let edges = document["edges"].as_array().expect("edges");
        assert!(!edges.is_empty());
        for edge in edges {
            for required in ["confidence", "provenance", "evidence", "file", "line"] {
                assert!(
                    edge.get(required).is_some(),
                    "{args:?}: an edge was serialised without `{required}`: {edge}"
                );
            }
            assert_ne!(
                edge["provenance"], "model-inference",
                "no language model may produce graph structure (RULE 007)"
            );
        }
    }
}

// ── 1.4: `--exclude-tests` (#164) ───────────────────────────────────────

fn assert_conforms_to(version: &str, label: &str, document: &Value) {
    let mut problems = Vec::new();
    validate(
        document,
        &schema_version_file(version),
        label,
        &mut problems,
    );
    assert!(
        problems.is_empty(),
        "{label} does not conform to schema {version}:\n  {}",
        problems.join("\n  ")
    );
}

/// A document produced with the flag declares 1.4 and conforms to it, and to
/// 1.3 it is a different version: the minor bump is real, not a label.
#[test]
fn documents_with_excluded_tests_conform_to_1_4() {
    for args in [
        vec![
            "trace",
            "loadOrders",
            "--json",
            "--exclude-tests",
            "--path",
            "<clean>",
        ],
        vec![
            "blast",
            "loadOrders",
            "--json",
            "--exclude-tests",
            "--path",
            "<clean>",
        ],
        vec!["diff", "<clean>", "<clean>", "--json", "--exclude-tests"],
        vec!["match", "--json", "--exclude-tests", "<fixtures>"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.4", "{args:?}");
        assert_conforms_to("1.4", &format!("{args:?}"), &document);

        let mut problems = Vec::new();
        validate(&document, &schema(), "as 1.3", &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("schema_version")),
            "{args:?}: a 1.4 document validated as 1.3: {problems:?}"
        );
    }
}

/// A document produced without the flag is a 1.3 document, and is also
/// exactly what 1.4 allows once its version is read as 1.4: 1.4 only adds.
#[test]
fn documents_without_the_flag_still_declare_1_3_and_1_4_only_adds() {
    for args in [
        vec!["trace", "loadOrders", "--json", "--path", "<clean>"],
        vec!["blast", "loadOrders", "--json", "--path", "<clean>"],
        vec!["diff", "<clean>", "<clean>", "--json"],
    ] {
        let mut document = json_of(&args);
        assert_eq!(document["schema_version"], "1.3", "{args:?}");
        assert!(document["summary"].get("excluded_tests").is_none());
        document["schema_version"] = Value::String("1.4".to_owned());
        assert_conforms_to("1.4", &format!("{args:?} read as 1.4"), &document);
    }
}

/// 1.4 is 1.3 with two optional properties and a new version: nothing else
/// may differ, or "additive" would be a claim rather than a fact.
#[test]
fn schema_1_4_is_1_3_plus_the_exclusion_and_nothing_else() {
    let mut newer = schema_version_file("1.4");
    let mut older = schema();
    for document in [&mut newer, &mut older] {
        let object = document.as_object_mut().expect("object");
        for key in ["$id", "title", "description"] {
            object.remove(key);
        }
        document["properties"]["schema_version"]
            .as_object_mut()
            .expect("object")
            .retain(|key, _| key == "type");
    }
    newer["properties"]["summary"]["properties"]
        .as_object_mut()
        .expect("object")
        .remove("excluded_tests")
        .expect("1.4 adds summary.excluded_tests");
    newer["properties"]["result"]["oneOf"][2]["properties"]
        .as_object_mut()
        .expect("object")
        .remove("excluded_tests")
        .expect("1.4 adds the diff result's excluded_tests");
    assert_eq!(newer, older);
}

/// The diff result's exclusion counts and the envelope summary's carry one
/// shape, so one key means one thing in a document.
#[test]
fn the_exclusion_has_one_shape_wherever_it_appears() {
    let schema = schema_version_file("1.4");
    let summary = &schema["properties"]["summary"]["properties"]["excluded_tests"];
    let diff =
        &schema["properties"]["result"]["oneOf"][2]["properties"]["excluded_tests"]["properties"];
    for side in ["before", "after"] {
        assert_eq!(summary["required"], diff[side]["required"], "{side}");
        assert_eq!(summary["properties"], diff[side]["properties"], "{side}");
    }
    assert!(!summary["required"].as_array().expect("required").is_empty());
    assert!(
        !schema["properties"]["summary"]["required"]
            .as_array()
            .expect("required")
            .iter()
            .any(|r| r == "excluded_tests"),
        "the exclusion is optional: a document without the flag has none"
    );
}

// ── 1.5: each diff tree's parse problems (#179) ─────────────────────────

/// A diff over trees holding unparsable files declares 1.5 and conforms to
/// it, with or without `--exclude-tests`, and is not a 1.4 document.
#[test]
fn diff_documents_with_parse_problems_conform_to_1_5() {
    for args in [
        vec!["diff", "<fixtures>", "<fixtures>", "--json"],
        vec!["diff", "<fixtures>", "<fixtures>", "--json", "--strict"],
        vec![
            "diff",
            "<fixtures>",
            "<fixtures>",
            "--json",
            "--exclude-tests",
        ],
        vec!["diff", "<clean>", "<fixtures>", "--json"],
        vec!["diff", "<fixtures>", "<clean>", "--json"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.5", "{args:?}");
        assert_conforms_to("1.5", &format!("{args:?}"), &document);
        assert!(document["result"]["parsing"].is_object(), "{args:?}");

        // Read as 1.4 it does not conform, and the only thing wrong is the
        // fields 1.5 adds: without them, it is a 1.4 document.
        let mut as_1_4 = document.clone();
        as_1_4["schema_version"] = Value::String("1.4".to_owned());
        let mut problems = Vec::new();
        validate(
            &as_1_4,
            &schema_version_file("1.4"),
            "as 1.4",
            &mut problems,
        );
        assert!(!problems.is_empty(), "{args:?}: 1.5 validated as 1.4");
        let result = as_1_4["result"].as_object_mut().expect("result");
        result.remove("parsing");
        result.remove("incomplete");
        assert_conforms_to("1.4", &format!("{args:?} without either"), &as_1_4);
    }
}

/// A diff whose trees both parse cleanly is the 1.3 document it always was,
/// and also exactly what 1.5 allows once its version is read as 1.5.
#[test]
fn a_clean_diff_still_declares_1_3_and_1_5_only_adds() {
    for (args, version) in [
        (vec!["diff", "<clean>", "<clean>", "--json"], "1.3"),
        (
            vec!["diff", "<clean>", "<clean>", "--json", "--exclude-tests"],
            "1.4",
        ),
    ] {
        let mut document = json_of(&args);
        assert_eq!(document["schema_version"], version, "{args:?}");
        assert!(document["result"].get("parsing").is_none(), "{args:?}");
        assert_conforms_to(version, &format!("{args:?}"), &document);
        document["schema_version"] = Value::String("1.5".to_owned());
        assert_conforms_to("1.5", &format!("{args:?} read as 1.5"), &document);
    }
}

/// Each side of `parsing` carries the envelope's own shapes, so a
/// diagnostic and a failed-file count mean one thing wherever they appear.
#[test]
fn each_side_of_parsing_has_the_envelope_shapes() {
    let schema = schema_version_file("1.5");
    let parsing = &schema["properties"]["result"]["oneOf"][2]["properties"]["parsing"];
    for side in ["before", "after"] {
        let properties = &parsing["properties"][side]["properties"];
        assert_eq!(
            properties["diagnostics"]["items"], schema["properties"]["diagnostics"]["items"],
            "{side}"
        );
        assert_eq!(
            properties["files_failed"],
            schema["properties"]["summary"]["properties"]["files_failed"],
            "{side}"
        );
    }
}

/// 1.5 is 1.4 with its three additions — the trace result's record of where
/// it stopped looking (#197, #206), each diff tree's parse problems (#179) and
/// the `incomplete` flag of all three results (#256, #270) — and nothing else.
#[test]
fn schema_1_5_is_1_4_plus_its_three_additions_and_nothing_else() {
    let mut newer = schema_version_file("1.5");
    let mut older = schema_version_file("1.4");
    for document in [&mut newer, &mut older] {
        let object = document.as_object_mut().expect("object");
        for key in ["$id", "title", "description"] {
            object.remove(key);
        }
        document["properties"]["schema_version"]
            .as_object_mut()
            .expect("object")
            .retain(|key, _| key == "type");
        let trace = &mut document["properties"]["result"]["oneOf"][0];
        trace.as_object_mut().expect("object").remove("description");
        trace["properties"]["stop"]
            .as_object_mut()
            .expect("object")
            .remove("description");
    }

    for (branch, name) in ["trace", "blast", "diff"].into_iter().enumerate() {
        let flag = newer["properties"]["result"]["oneOf"][branch]["properties"]
            .as_object_mut()
            .expect("object")
            .remove("incomplete")
            .unwrap_or_else(|| panic!("1.5 adds the {name} result's incomplete"));
        assert_eq!(flag["const"], true, "{name}: absent, never false");
    }
    let trace = &mut newer["properties"]["result"]["oneOf"][0]["properties"];
    for added in ["truncated", "max_paths"] {
        trace
            .as_object_mut()
            .expect("object")
            .remove(added)
            .unwrap_or_else(|| panic!("1.5 adds the trace result's {added}"));
    }
    for path in ["/stop/enum", "/steps/items/properties/stop/enum"] {
        let values = trace
            .pointer_mut(path)
            .and_then(Value::as_array_mut)
            .expect("enum");
        assert_eq!(values.pop(), Some(Value::from("excluded-tests")), "{path}");
    }

    let parsing = newer["properties"]["result"]["oneOf"][2]["properties"]
        .as_object_mut()
        .expect("object")
        .remove("parsing")
        .expect("1.5 adds the diff result's parsing");
    assert!(
        !newer["properties"]["result"]["oneOf"][2]["required"]
            .as_array()
            .expect("required")
            .iter()
            .any(|r| r == "parsing"),
        "parsing is optional: a diff of clean trees has none"
    );
    assert_eq!(parsing["required"], serde_json::json!(["before", "after"]));

    assert_eq!(newer, older);
}

// ── 1.5: where a trace stopped looking (#197, #206) ─────────────────────

/// A trace the path limit cut, and one `--exclude-tests` stopped, each
/// declare 1.5 and conform to it; read as 1.4 their version is wrong.
#[test]
fn a_trace_cut_short_declares_1_5_and_conforms() {
    struct Removed(PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root =
        Removed(std::env::temp_dir().join(format!("cartograph-schema-1-5-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&root.0);
    let write = |relative: &str, contents: &str| {
        let path = root.0.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    };
    write("dense/app/__init__.py", "");
    write(
        "dense/app/models.py",
        "from django.db import models\n\nclass Order(models.Model):\n    pass\n",
    );
    write(
        "dense/app/svc.py",
        "from .models import Order\n\ndef f0():\n    Order.objects.all()\n    f1()\n    f2()\n\n\
         def f1():\n    Order.objects.all()\n    f2()\n    f0()\n\n\
         def f2():\n    Order.objects.all()\n    f0()\n    f1()\n",
    );
    write(
        "testing-tree/testing/models.py",
        "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
    );
    write(
        "testing-tree/testing/server.py",
        "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n\n@app.route('/api/orders', methods=['GET'])\ndef list_orders():\n    return Order.objects.all()\n",
    );
    write(
        "testing-tree/web/client.ts",
        "export async function loadOrders() {\n  return fetch('/api/orders', { method: 'GET' });\n}\n",
    );
    let dense = root.0.join("dense");
    let testing = root.0.join("testing-tree");
    let (dense, testing) = (
        dense.to_str().expect("UTF-8"),
        testing.to_str().expect("UTF-8"),
    );

    for (label, args, key) in [
        (
            "cut",
            vec!["trace", "f0", "--json", "--max-paths", "2", "--path", dense],
            "truncated",
        ),
        (
            "excluded",
            vec![
                "trace",
                "loadOrders",
                "--json",
                "--exclude-tests",
                "--path",
                testing,
            ],
            "excluded-tests",
        ),
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.5", "{label}");
        assert!(document["result"].to_string().contains(key), "{label}");
        assert_conforms_to("1.5", label, &document);

        let mut problems = Vec::new();
        validate(
            &document,
            &schema_version_file("1.4"),
            "as 1.4",
            &mut problems,
        );
        assert!(
            problems.iter().any(|p| p.contains("schema_version")),
            "{label}: a 1.5 document validated as 1.4: {problems:?}"
        );
    }
}

// ── 1.5: a result over a tree that was not read in full (#256, #270) ────

/// `trace`, `blast` and `diff` over a tree holding a file that cannot be
/// parsed say so in the result, declare 1.5 and conform to it. Over a tree
/// that was read in full they carry no such key and declare what they did.
#[test]
fn an_incomplete_result_is_flagged_and_conforms_to_1_5() {
    let cases: [&[&str]; 4] = [
        &["trace", "http.ts", "--json", "--path", "<fixtures>"],
        &["blast", "http.ts", "--json", "--path", "<fixtures>"],
        &[
            "blast",
            "http.ts",
            "--json",
            "--exclude-tests",
            "--path",
            "<fixtures>",
        ],
        &["diff", "<fixtures>", "<fixtures>", "--json"],
    ];
    for args in cases {
        let document = json_of(args);
        assert_eq!(document["result"]["incomplete"], true, "{args:?}");
        assert_eq!(document["schema_version"], "1.5", "{args:?}");
        assert_conforms_to("1.5", &format!("{args:?}"), &document);
    }
    let cases: [&[&str]; 3] = [
        &["trace", "loadOrders", "--json", "--path", "<clean>"],
        &["blast", "loadOrders", "--json", "--path", "<clean>"],
        &["diff", "<clean>", "<clean>", "--json"],
    ];
    for args in cases {
        let document = json_of(args);
        assert!(document["result"].is_object(), "{args:?}: {document}");
        assert!(document["result"].get("incomplete").is_none(), "{args:?}");
        assert_eq!(document["schema_version"], "1.3", "{args:?}");
    }
}

// ── 1.6: what was passed over, and `symbols` (#302, #303, #305) ─────────

/// A tree with a model name two classes share and a Vue file.
fn tree_with_gaps() -> throwaway::Dir {
    let model = "from django.db import models\n\nclass Order(models.Model):\n    \
                 class Meta:\n        db_table = 'orders'\n";
    throwaway::Dir::with(&[
        ("a/models.py", model),
        ("b/models.py", model),
        (
            "app/models.py",
            &model.replace("Order", "User").replace("orders", "users"),
        ),
        ("web/Page.vue", "<template></template>\n"),
    ])
}

/// A throwaway directory, removed when dropped.
mod throwaway {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct Dir(pub PathBuf);

    impl Dir {
        pub fn with(files: &[(&str, &str)]) -> Self {
            static MADE: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "cartograph-schema-gaps-{}-{}",
                std::process::id(),
                MADE.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            for (relative, contents) in files {
                let path = root.join(relative);
                std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
                std::fs::write(path, contents).expect("write");
            }
            Self(root)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// The documents that carry a gap declare 1.6 and conform to it, whatever
/// else they carry. `match` and `diff` never do, and `match`'s is frozen.
#[test]
fn documents_that_say_what_was_passed_over_conform_to_1_6() {
    let tree = tree_with_gaps();
    let root = tree.0.to_str().expect("UTF-8 temp path");
    for args in [
        vec![root, "--json"],
        vec!["trace", "User", "--json", "--path", root],
        vec!["blast", "users", "--json", "--path", root],
        vec![
            "blast",
            "users",
            "--json",
            "--exclude-tests",
            "--path",
            root,
        ],
        vec!["symbols", root, "--json"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.6", "{args:?}");
        assert_conforms_to("1.6", &format!("{args:?}"), &document);
        assert_eq!(document["summary"]["orm_ambiguous"], 1, "{args:?}");
        assert_eq!(
            document["summary"]["unsupported_files"],
            serde_json::json!({ "vue": 1 }),
            "{args:?}"
        );
    }
    for args in [
        vec!["match", root, "--json"],
        vec!["diff", root, root, "--json"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.3", "{args:?}");
        assert!(
            document["summary"].get("unsupported_files").is_none(),
            "{args:?}"
        );
    }
}

/// `symbols` is new in 1.6, so every document of it declares 1.6, the error
/// one included.
#[test]
fn every_symbols_document_conforms_to_1_6() {
    for args in [
        vec!["symbols", "<clean>", "--json"],
        vec!["symbols", "<clean>", "--json", "--kind", "table"],
        vec!["symbols", "<clean>", "--json", "--exclude-tests"],
        vec!["symbols", "<fixtures>", "--json"],
        vec!["symbols", "no/such/folder", "--json"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.6", "{args:?}");
        assert_eq!(document["command"], "symbols", "{args:?}");
        assert_conforms_to("1.6", &format!("{args:?}"), &document);
    }
    let document = json_of(&["symbols", "<clean>", "--json"]);
    assert_eq!(
        document["result"]["symbols"].as_array().map(Vec::len),
        document["nodes"].as_array().map(Vec::len),
        "every node is a symbol"
    );
}

/// 1.6 is 1.5 with two optional counts, one command and its result branch, and
/// nothing else.
#[test]
fn schema_1_6_is_1_5_plus_its_additions_and_nothing_else() {
    let mut newer = schema_version_file("1.6");
    let mut older = schema_version_file("1.5");
    for document in [&mut newer, &mut older] {
        let object = document.as_object_mut().expect("object");
        for key in ["$id", "title", "description"] {
            object.remove(key);
        }
        document["properties"]["schema_version"]
            .as_object_mut()
            .expect("object")
            .retain(|key, _| key == "type");
    }
    let summary = &mut newer["properties"]["summary"];
    for added in ["orm_ambiguous", "unsupported_files"] {
        summary["properties"]
            .as_object_mut()
            .expect("object")
            .remove(added)
            .unwrap_or_else(|| panic!("1.6 adds summary.{added}"));
        assert!(
            !summary["required"]
                .as_array()
                .expect("required")
                .iter()
                .any(|r| r == added),
            "{added} is optional"
        );
    }
    let commands = newer["properties"]["command"]["enum"]
        .as_array_mut()
        .expect("enum");
    assert_eq!(commands.pop(), Some(Value::from("symbols")));
    let branches = newer["properties"]["result"]["oneOf"]
        .as_array_mut()
        .expect("oneOf");
    assert_eq!(branches.len(), 4);
    branches.pop();
    assert_eq!(newer, older);
}

// ── 1.7: what was held back (#317, #320, #322) ──────────────────────────

/// A document that says what was held back declares 1.7 and conforms to it.
#[test]
fn documents_that_say_what_was_held_back_conform_to_1_7() {
    let server = "from fastapi import FastAPI\nfrom rest_framework.routers import DefaultRouter\n\
                  from models import Order\napp = FastAPI()\nrouter = DefaultRouter()\n\
                  router.register('orders', Order)\n\n\
                  @app.get('/api/orders')\ndef list_orders(session):\n    \
                  return session.query(Order).all()\n";
    let models = "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
                  class Order(Base):\n    __tablename__ = 'orders'\n";
    let refused = "export const load = () => fetch(`${process.env.API}/api/orders`);\n";
    let linked = "export const load = () => fetch('/api/orders');\n";
    let tree = |client: &str| {
        throwaway::Dir::with(&[
            ("main.py", server),
            ("models.py", models),
            ("web.ts", client),
            ("web/Page.vue", "<template></template>\n"),
        ])
    };
    let (before, after) = (tree(linked), tree(refused));
    let (before, after) = (
        before.0.to_str().expect("UTF-8 temp path"),
        after.0.to_str().expect("UTF-8 temp path"),
    );
    for args in [
        vec![after, "--json"],
        vec!["trace", "list_orders", "--json", "--path", after],
        vec!["blast", "list_orders", "--json", "--path", after],
        vec![
            "blast",
            "orders",
            "--json",
            "--exclude-tests",
            "--path",
            after,
        ],
        vec!["symbols", after, "--json"],
        vec!["diff", before, after, "--json"],
    ] {
        let document = json_of(&args);
        assert_eq!(document["schema_version"], "1.7", "{args:?}");
        assert_conforms_to("1.7", &format!("{args:?}"), &document);
    }
    // `match` is frozen, and a diff that removes nothing says nothing.
    for args in [
        vec!["match", after, "--json"],
        vec!["diff", after, after, "--json"],
    ] {
        assert_eq!(json_of(&args)["schema_version"], "1.3", "{args:?}");
    }
}

/// So does a `blast` whose target table is named by several models, and by them
/// alone (#327).
#[test]
fn a_blast_of_a_table_several_models_name_conforms_to_1_7() {
    let model = |class: &str| {
        format!(
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
             class {class}(Base):\n    __tablename__ = 'users'\n"
        )
    };
    let tree = throwaway::Dir::with(&[
        ("shop/models.py", &model("ShopUser")),
        ("crm/models.py", &model("CrmUser")),
        ("a/models.py", &model("User")),
        ("b/models.py", &model("User")),
    ]);
    let path = tree.0.to_str().expect("UTF-8 temp path");
    let document = json_of(&["blast", "table:users", "--json", "--path", path]);
    assert_eq!(document["schema_version"], "1.7");
    assert_conforms_to("1.7", "blast of a table with four models", &document);
    let named = document["result"]["named_by"].as_array().expect("named_by");
    assert_eq!(named.len(), 4, "{document:#}");
    assert_eq!(named[0]["refused"], true);
    assert!(named[2].get("refused").is_none(), "{document:#}");
    let one = json_of(&["blast", "ShopUser", "--json", "--path", path]);
    assert_ne!(one["schema_version"], "1.7");
    assert!(one["result"].get("named_by").is_none(), "{one:#}");

    // One entry, when a subclass has the table of a refused model.
    let shared = model("User") + "class Admin(User): pass\n";
    let other = model("User").replace("'users'", "'accounts'");
    let tree = throwaway::Dir::with(&[("a/models.py", &shared), ("b/models.py", &other)]);
    let path = tree.0.to_str().expect("UTF-8 temp path");
    let document = json_of(&["blast", "table:users", "--json", "--path", path]);
    assert_eq!(document["schema_version"], "1.7");
    assert_conforms_to("1.7", "blast of a refused model's table", &document);
    let named = document["result"]["named_by"].as_array().expect("named_by");
    assert_eq!(named.len(), 1, "{document:#}");
}

/// 1.7 is 1.6 with four optional keys, and nothing else.
#[test]
fn schema_1_7_is_1_6_plus_its_additions_and_nothing_else() {
    let mut newer = schema_version_file("1.7");
    let mut older = schema_version_file("1.6");
    for document in [&mut newer, &mut older] {
        let object = document.as_object_mut().expect("object");
        for key in ["$id", "title", "description"] {
            object.remove(key);
        }
        document["properties"]["schema_version"]
            .as_object_mut()
            .expect("object")
            .retain(|key, _| key == "type");
    }
    for (place, added) in [
        ("/properties/summary", "unread_routers"),
        ("/properties/result/oneOf/1", "refused"),
        ("/properties/result/oneOf/1", "named_by"),
        (
            "/properties/result/oneOf/2/properties/removed/items",
            "unproved",
        ),
    ] {
        let object = newer.pointer_mut(place).expect(place);
        object["properties"]
            .as_object_mut()
            .expect("object")
            .remove(added)
            .unwrap_or_else(|| panic!("1.7 adds {place} {added}"));
        let required = object["required"].as_array().expect("required");
        assert!(!required.iter().any(|r| r == added), "{added} is optional");
    }
    assert_eq!(newer, older);
}

// ── 1.8: what rests on a default (#328) ─────────────────────────────────

/// A server whose router is included with `prefix`, and a client of it.
fn behind(prefix: &str) -> throwaway::Dir {
    throwaway::Dir::with(&[
        (
            "config.py",
            "from pydantic_settings import BaseSettings\n\nclass Settings(BaseSettings):\n    \
             API_V1_STR: str = '/api/v1'\n\nsettings = Settings()\n",
        ),
        (
            "main.py",
            &format!(
                "from fastapi import APIRouter, FastAPI\nfrom config import settings\n\
                 from models import Order\napp = FastAPI()\nrouter = APIRouter()\n\n\
                 @router.get('/orders')\ndef list_orders(session):\n    \
                 return session.query(Order).all()\n\napp.include_router(router, prefix={prefix})\n"
            ),
        ),
        (
            "models.py",
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
             class Order(Base):\n    __tablename__ = 'orders'\n",
        ),
        (
            "web.ts",
            "export const load = () => fetch('/api/v1/orders');\n",
        ),
    ])
}

/// A document with an edge that rests on a default declares 1.8 and conforms to
/// it; one without is what it was.
#[test]
fn documents_with_an_edge_that_rests_on_a_default_conform_to_1_8() {
    let (stated, fixed) = (behind("settings.API_V1_STR"), behind("'/api/v1'"));
    let stated = stated.0.to_str().expect("UTF-8 temp path");
    let fixed = fixed.0.to_str().expect("UTF-8 temp path");
    for args in [
        vec!["<tree>", "--json"],
        vec!["trace", "load", "--json", "--path", "<tree>"],
        vec!["blast", "orders", "--json", "--path", "<tree>"],
        vec!["symbols", "<tree>", "--json"],
        vec!["diff", "<tree>", "<tree>", "--json"],
        vec!["match", "<tree>", "--json"],
    ] {
        let on = |tree| {
            args.iter()
                .map(move |arg| if *arg == "<tree>" { tree } else { *arg })
        };
        let document = json_of(&on(stated).collect::<Vec<_>>());
        assert_eq!(document["schema_version"], "1.8", "{args:?}");
        let without = json_of(&on(fixed).collect::<Vec<_>>());
        assert_ne!(without["schema_version"], "1.8", "{args:?}");
        for key in [
            "prefix_defaults",
            "default_prefix_edges",
            "rests_on_default",
        ] {
            assert!(!without.to_string().contains(key), "{args:?}: {key}");
        }
        let expected = serde_json::json!([{
            "setting": "settings.API_V1_STR", "value": "/api/v1",
            "file": "config.py", "line": 4, "kind": "setting"
        }]);
        if args[0] == "match" {
            // Its payload is a shape of its own.
            assert_eq!(document["totals"]["default_prefix_edges"], 1);
            let candidate = &document["matches"][0]["candidates"][0];
            assert_eq!(candidate["prefix_defaults"], expected);
            continue;
        }
        assert_conforms_to("1.8", &format!("{args:?}"), &document);
        assert_eq!(document["summary"]["default_prefix_edges"], 1, "{args:?}");
        let edges = document["edges"].as_array().expect("edges");
        let marked: Vec<&Value> = edges
            .iter()
            .filter_map(|edge| edge.get("prefix_defaults"))
            .collect();
        assert_eq!(marked, [&expected], "{args:?}");
    }
    // The before tree's default is only in the lists of the `diff`.
    let document = json_of(&["diff", stated, fixed, "--json"]);
    assert_eq!(document["schema_version"], "1.8");
    assert_conforms_to("1.8", "diff from a default to a literal", &document);
    let change = &document["result"]["changed"][0];
    assert_eq!(change["fields"], serde_json::json!(["confidence"]));
    assert_eq!(change["before"]["prefix_defaults"][0]["value"], "/api/v1");
    assert!(change["after"].get("prefix_defaults").is_none());
}

/// Each dependent whose route goes over such an edge says so, and no other.
#[test]
fn a_blast_marks_the_dependents_that_rest_on_a_default() {
    let tree = behind("settings.API_V1_STR");
    let path = tree.0.to_str().expect("UTF-8 temp path");
    let document = json_of(&["blast", "table:orders", "--json", "--path", path]);
    let reached = document["result"]["reached"].as_array().expect("reached");
    let marked = |marked: bool| -> Vec<&str> {
        reached
            .iter()
            .filter(|entry| entry.get("rests_on_default").is_some() == marked)
            .filter_map(|entry| entry["node"]["name"].as_str())
            .collect()
    };
    assert_eq!(marked(false), ["Order", "list_orders"], "{document:#}");
    assert_eq!(marked(true), ["load"], "{document:#}");
}

/// 1.8 is 1.7 with optional keys, and nothing else.
#[test]
fn schema_1_8_is_1_7_plus_its_additions_and_nothing_else() {
    let mut newer = schema_version_file("1.8");
    let mut older = schema_version_file("1.7");
    for document in [&mut newer, &mut older] {
        let object = document.as_object_mut().expect("object");
        for key in ["$id", "title", "description"] {
            object.remove(key);
        }
        document["properties"]["schema_version"]
            .as_object_mut()
            .expect("object")
            .retain(|key, _| key == "type");
    }
    let diff = "/properties/result/oneOf/2/properties";
    for (place, added) in [
        ("/properties/summary", "default_prefix_edges"),
        ("/properties/edges/items", "prefix_defaults"),
        (
            "/properties/result/oneOf/1/properties/reached/items",
            "rests_on_default",
        ),
        (
            &format!("{diff}/added/items/properties/facts"),
            "prefix_defaults",
        ),
        (
            &format!("{diff}/removed/items/properties/facts"),
            "prefix_defaults",
        ),
        (
            &format!("{diff}/changed/items/properties/before"),
            "prefix_defaults",
        ),
        (
            &format!("{diff}/changed/items/properties/after"),
            "prefix_defaults",
        ),
    ] {
        let object = newer.pointer_mut(place).expect(place);
        object["properties"]
            .as_object_mut()
            .expect("object")
            .remove(added)
            .unwrap_or_else(|| panic!("1.8 adds {place} {added}"));
        let required = object["required"].as_array().expect("required");
        assert!(!required.iter().any(|r| r == added), "{added} is optional");
    }
    assert_eq!(newer, older);
}
