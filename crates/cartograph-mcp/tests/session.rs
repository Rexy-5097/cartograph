//! The MCP session, tested without a transport.
//!
//! Everything that decides *whether* a question may be answered is here, and
//! none of it needs a protocol stream. That separation is deliberate: the
//! security property — one repository per session, refused before analysis — is
//! not a property of MCP, and a test that had to speak JSON-RPC to check it
//! would be testing the wrong layer.
//!
//! Trees are throwaway fixtures written under the temporary directory, so these
//! run anywhere and touch no corpus.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cartograph_mcp::server::{dispatch, instructions, tools};
use cartograph_mcp::{Grant, QueryError, Session};
use rmcp::model::CallToolRequestParams;

/// A pair of tiny repositories, removed when the test finishes.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-mcp-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    /// Writes a minimal analysable repository and returns its path.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.join("api")).expect("create");
        std::fs::write(
            path.join("api/models.py"),
            "from django.db import models\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
        )
        .expect("write");
        std::fs::write(
            path.join("api/routes.py"),
            "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n@app.route('/api/orders')\ndef list_orders():\n    return Order.objects.all()\n",
        )
        .expect("write");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn session(trees: Vec<PathBuf>) -> Session {
    Session::new(
        Grant::new("granted-repository", trees)
            .authorize()
            .expect("the grant authorizes"),
    )
}

fn call(name: &str, args: &serde_json::Value) -> CallToolRequestParams {
    // `CallToolRequestParams` is `#[non_exhaustive]`; its builder is the
    // supported way to construct one.
    let request = CallToolRequestParams::new(name.to_owned());
    args.as_object().map_or_else(
        || request.clone(),
        |arguments| request.clone().with_arguments(arguments.clone()),
    )
}

fn refusal(error: &QueryError) -> String {
    error.message()
}

// ── the grant ───────────────────────────────────────────────────────

#[test]
fn a_grant_with_no_identity_is_refused_at_startup() {
    assert!(
        Grant::new("", vec![PathBuf::from("x")])
            .authorize()
            .is_err()
    );
    assert!(
        Grant::new("   ", vec![PathBuf::from("x")])
            .authorize()
            .is_err()
    );
}

#[test]
fn a_grant_with_no_tree_is_refused_at_startup() {
    assert!(Grant::new("id", Vec::new()).authorize().is_err());
}

#[test]
fn the_session_reports_how_many_trees_it_holds_but_not_which() {
    let session = session(vec![PathBuf::from("a"), PathBuf::from("b")]);
    assert_eq!(session.tree_count(), 2);
}

// ── one repository per session ──────────────────────────────────────

#[test]
fn the_authorized_repository_answers() {
    let fixture = Fixture::new("authorized");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let map = session.map(&repo).expect("the granted tree is analysed");
    assert!(
        map.map.totals.artefacts > 0,
        "the fixture must produce a graph"
    );
    assert!(!map.map.languages.is_empty());
}

#[test]
fn an_ungranted_repository_is_refused() {
    let fixture = Fixture::new("ungranted");
    let granted = fixture.repo("granted");
    let other = fixture.repo("other");
    let session = session(vec![granted]);

    let error = session.map(&other).expect_err("refused");
    assert!(matches!(error, QueryError::Refused(_)));
}

/// The refusal must arrive before the analyser opens anything. The path does
/// not exist, so a pipeline failure would have been `InvalidPath`.
#[test]
fn a_refusal_precedes_analysis() {
    let session = session(vec![PathBuf::from("granted")]);
    let error = session
        .map(Path::new("no/such/directory/anywhere"))
        .expect_err("refused");

    assert!(
        matches!(error, QueryError::Refused(_)),
        "authorization must answer first, not the analyser"
    );
}

/// A tree granted to one session is not granted to another.
#[test]
fn one_session_cannot_reach_another_sessions_repository() {
    let fixture = Fixture::new("cross");
    let a = fixture.repo("a");
    let b = fixture.repo("b");

    let first = session(vec![a.clone()]);
    let second = session(vec![b.clone()]);

    assert!(matches!(
        first.map(&b).expect_err("refused"),
        QueryError::Refused(_)
    ));
    assert!(matches!(
        second.map(&a).expect_err("refused"),
        QueryError::Refused(_)
    ));
}

// ── the diff rule ───────────────────────────────────────────────────

#[test]
fn a_diff_over_two_granted_trees_of_one_repository_is_allowed() {
    let fixture = Fixture::new("diff-ok");
    let before = fixture.repo("before");
    let after = fixture.repo("after");
    let session = session(vec![before.clone(), after.clone()]);

    let answer = session.diff(&before, &after).expect("both granted");
    // Identical fixtures, so nothing moved. What matters is that it ran.
    assert_eq!(answer.added, 0);
    assert_eq!(answer.removed, 0);
}

/// Repository A as `before` with repository B as `after`, refused in either
/// position because B was never granted.
#[test]
fn a_diff_naming_an_ungranted_repository_is_refused_in_either_position() {
    let fixture = Fixture::new("diff-refused");
    let granted = fixture.repo("granted");
    let other = fixture.repo("other");
    let session = session(vec![granted.clone()]);

    assert!(matches!(
        session.diff(&granted, &other).expect_err("refused"),
        QueryError::Refused(_)
    ));
    assert!(matches!(
        session.diff(&other, &granted).expect_err("refused"),
        QueryError::Refused(_)
    ));
}

// ── the tools ───────────────────────────────────────────────────────

#[test]
fn trace_follows_a_symbol_and_reports_its_evidence() {
    let fixture = Fixture::new("trace");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let answer = session
        .trace(&repo, "list_orders", 10)
        .expect("the symbol resolves");
    assert_eq!(answer.from.name, "list_orders");
    assert!(
        !answer.steps.is_empty(),
        "the fixture's handler reaches a model"
    );
    assert!(!answer.steps[0].evidence.is_empty());
}

#[test]
fn blast_reports_what_depends_on_a_symbol() {
    let fixture = Fixture::new("blast");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let answer = session.blast(&repo, "orders").expect("the table resolves");
    assert_eq!(answer.target.name, "orders");
}

#[test]
fn an_unknown_symbol_is_reported_as_not_found_rather_than_guessed_at() {
    let fixture = Fixture::new("unknown");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let error = session
        .trace(&repo, "no_such_symbol", 10)
        .expect_err("none");
    assert!(matches!(error, QueryError::NotFound(_)));
    assert!(refusal(&error).contains("no_such_symbol"));
}

#[test]
fn a_map_is_byte_identical_across_runs() {
    let fixture = Fixture::new("determinism");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let first = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
    for _ in 0..3 {
        let again = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
        assert_eq!(first, again, "the map changed between runs");
    }
}

// ── the tool surface ────────────────────────────────────────────────

/// The security surface, asserted rather than assumed: there is no tool that
/// authorizes, sets, switches or adds a repository.
#[test]
fn no_tool_can_change_the_authorization() {
    let session = session(vec![PathBuf::from("granted")]);

    for forbidden in [
        "authorize",
        "set_repository",
        "switch_repository",
        "add_repository",
        "grant",
        "open",
    ] {
        let error = dispatch(
            &session,
            forbidden,
            &call(forbidden, &serde_json::json!({})),
        )
        .expect_err("no such tool");
        assert!(
            matches!(error, QueryError::Invalid(_)),
            "`{forbidden}` must not be a tool"
        );
    }
}

#[test]
fn an_unknown_tool_is_refused_and_names_what_is_offered() {
    let session = session(vec![PathBuf::from("granted")]);
    let error =
        dispatch(&session, "wat", &call("wat", &serde_json::json!({}))).expect_err("unknown");

    let message = refusal(&error);
    for expected in ["map", "trace", "blast", "diff"] {
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn a_malformed_request_is_refused_without_analysing_anything() {
    // `tree` missing, with two it could mean.
    let two = session(vec![PathBuf::from("before"), PathBuf::from("after")]);
    let error = dispatch(&two, "map", &call("map", &serde_json::json!({}))).expect_err("bad");
    assert!(matches!(error, QueryError::Invalid(_)));
    assert!(
        refusal(&error).contains("`before` and `after`"),
        "{error:?}"
    );

    // `tree` present but the wrong type: never read as left out.
    let session = session(vec![PathBuf::from("granted")]);
    for wrong in [serde_json::json!(42), serde_json::Value::Null] {
        let error = dispatch(
            &session,
            "map",
            &call("map", &serde_json::json!({ "tree": wrong })),
        )
        .expect_err("bad");
        assert!(matches!(error, QueryError::Invalid(_)));
        assert!(
            refusal(&error).starts_with("`tree` must be a string, or left out."),
            "{error:?}"
        );
    }

    // `symbol` missing.
    let error = dispatch(
        &session,
        "trace",
        &call("trace", &serde_json::json!({ "tree": "granted" })),
    )
    .expect_err("bad");
    assert!(matches!(error, QueryError::Invalid(_)));
}

#[test]
fn a_tool_call_naming_an_ungranted_tree_is_refused() {
    let session = session(vec![PathBuf::from("granted")]);
    let error = dispatch(
        &session,
        "map",
        &call("map", &serde_json::json!({ "tree": "somewhere-else" })),
    )
    .expect_err("refused");

    assert!(matches!(error, QueryError::Refused(_)));
}

// ── privacy ─────────────────────────────────────────────────────────

/// A refusal must not name what was refused, nor the identity that refused it.
#[test]
fn a_refusal_leaks_neither_path_nor_identity() {
    let secret = if cfg!(windows) {
        r"C:\workspace\clients\acme-secret\repo"
    } else {
        "/srv/clients/acme-secret/repo"
    };
    let session = Session::new(
        Grant::new("s3cr3t-identity-value", vec![PathBuf::from("granted")])
            .authorize()
            .expect("grant"),
    );

    let error = session.map(Path::new(secret)).expect_err("refused");
    let message = refusal(&error);

    for leak in [
        secret,
        "acme-secret",
        "clients",
        "workspace",
        "s3cr3t-identity-value",
        "C:\\",
        "/srv/",
    ] {
        assert!(
            !message.contains(leak),
            "a refusal leaked {leak:?}: {message}"
        );
    }
}

/// A `diff` names relationships, and none of its lists may say where the trees
/// are either.
#[test]
fn a_diff_with_entries_contains_no_path_and_no_identity() {
    let fixture = Fixture::new("diff-no-abs");
    let (before, after) = a_base_url_that_moves(&fixture);
    std::fs::write(after.join("b.ts"), "fetch('/api/orders');\n").expect("write");
    let session = session(vec![before.clone(), after.clone()]);
    for (before, after) in [(&before, &after), (&after, &before)] {
        let answer = as_json(&session.diff(before, after).expect("diff"));
        for list in ["removed_relationships", "added_relationships"] {
            assert_eq!(answer[list].as_array().map(Vec::len), Some(1), "{answer:#}");
        }
        let text = answer.to_string().replace("\\\\", "/");
        let root = fixture.root.to_string_lossy().replace('\\', "/");
        for leak in [
            root.as_str(),
            "C:/",
            "/home/",
            "/Users/",
            "granted-repository",
        ] {
            assert!(!text.contains(leak), "{leak:?} in {text}");
        }
    }
}

/// An answer is an aggregate and a set of relationships. It must not become a
/// way to read the machine it ran on.
#[test]
fn no_answer_contains_an_absolute_path() {
    let fixture = Fixture::new("no-abs");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    let map = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
    let trace = serde_json::to_string(&session.trace(&repo, "list_orders", 10).expect("trace"))
        .expect("json");

    for document in [&map, &trace] {
        assert!(!document.contains("C:\\"), "{document}");
        assert!(!document.contains("/home/"), "{document}");
        assert!(!document.contains("/Users/"), "{document}");
        // The fixture's own temporary root must not appear either.
        let root = fixture.root.to_string_lossy().replace('\\', "/");
        assert!(
            !document.replace('\\', "/").contains(root.as_str()),
            "the analysed path leaked: {document}"
        );
    }
}

/// The identity is opaque and never printed, including through `Debug`.
#[test]
fn the_session_never_prints_its_identity() {
    let session = Session::new(
        Grant::new("s3cr3t-identity-value", vec![PathBuf::from("granted")])
            .authorize()
            .expect("grant"),
    );

    let debugged = format!("{session:?}");
    assert!(!debugged.contains("s3cr3t-identity-value"), "{debugged}");
}

// ── T-008: a session reuses what it parsed, and never answers stale ──

/// Everything a session says about a tree, as one comparable string.
fn answers(session: &Session, tree: &Path) -> String {
    let map = serde_json::to_string(&session.map(tree).expect("map")).expect("json");
    let blast = session.blast(tree, "orders").map_or_else(
        |e| format!("error: {}", refusal(&e)),
        |a| serde_json::to_string(&a).expect("json"),
    );
    let trace = session.trace(tree, "list_orders", 10).map_or_else(
        |e| format!("error: {}", refusal(&e)),
        |a| serde_json::to_string(&a).expect("json"),
    );
    format!("{map}\n{blast}\n{trace}")
}

/// What a session that has never seen the tree says about it now.
fn cold_answers(tree: &Path) -> String {
    answers(&session(vec![tree.to_path_buf()]), tree)
}

#[test]
fn a_repeated_question_reuses_every_file_and_gives_the_same_answer() {
    let fixture = Fixture::new("cache-repeat");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);

    assert_eq!(session.last_analysis(&repo), None, "nothing analysed yet");
    let first = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
    let cold = session.last_analysis(&repo).expect("analysed");
    assert_eq!((cold.seen, cold.parsed, cold.reused), (2, 2, 0));

    let second = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
    let warm = session.last_analysis(&repo).expect("analysed");
    assert_eq!(
        (warm.seen, warm.parsed, warm.reused),
        (2, 0, 2),
        "an unchanged tree is not parsed again"
    );
    assert_eq!(first, second);

    // A different tool on the same tree reuses the same facts.
    session.trace(&repo, "list_orders", 10).expect("trace");
    assert_eq!(session.last_analysis(&repo).expect("analysed").parsed, 0);
}

#[test]
fn a_changed_file_is_parsed_again_and_the_answer_follows_the_tree() {
    let fixture = Fixture::new("cache-change");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let before = answers(&session, &repo);

    // The handler stops touching the model.
    std::fs::write(
        repo.join("api/routes.py"),
        "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route('/api/orders')\ndef list_orders():\n    return []\n",
    )
    .expect("write");

    let after = answers(&session, &repo);
    assert_ne!(before, after, "the answer must follow the edit");
    assert_eq!(after, cold_answers(&repo), "warm and cold must agree");

    session.map(&repo).expect("map");
    let stats = session.last_analysis(&repo).expect("analysed");
    assert_eq!((stats.parsed, stats.reused), (0, 2), "and it settles again");
}

#[test]
fn only_the_file_that_changed_is_parsed_again() {
    let fixture = Fixture::new("cache-one");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    session.map(&repo).expect("map");

    let mut models = std::fs::read_to_string(repo.join("api/models.py")).expect("read");
    models.push_str(
        "\n\nclass Invoice(models.Model):\n    class Meta:\n        db_table = 'invoices'\n",
    );
    std::fs::write(repo.join("api/models.py"), models).expect("write");

    let map = serde_json::to_string(&session.map(&repo).expect("map")).expect("json");
    let stats = session.last_analysis(&repo).expect("analysed");
    assert_eq!((stats.seen, stats.parsed, stats.reused), (2, 1, 1));
    assert_eq!(
        map,
        serde_json::to_string(&session_map_cold(&repo)).expect("json")
    );
}

fn session_map_cold(tree: &Path) -> impl serde::Serialize {
    session(vec![tree.to_path_buf()]).map(tree).expect("map")
}

#[test]
fn an_added_file_and_a_deleted_file_are_both_seen() {
    let fixture = Fixture::new("cache-add-delete");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    session.map(&repo).expect("map");

    std::fs::write(
        repo.join("api/extra.py"),
        "from .models import Order\n\ndef count_orders():\n    return Order.objects.count()\n",
    )
    .expect("write");
    assert_eq!(answers(&session, &repo), cold_answers(&repo));
    let added = session.last_analysis(&repo).expect("analysed");
    assert_eq!(added.seen, 3);

    std::fs::remove_file(repo.join("api/extra.py")).expect("remove");
    std::fs::remove_file(repo.join("api/routes.py")).expect("remove");
    session.map(&repo).expect("map");
    let removed = session.last_analysis(&repo).expect("analysed");
    assert_eq!((removed.seen, removed.evicted), (1, 2), "{removed:?}");
    assert_eq!(answers(&session, &repo), cold_answers(&repo));
}

#[test]
fn an_edit_that_restores_the_old_content_is_answered_from_the_new_tree() {
    // Same bytes as before, written again: the timestamp differs and the
    // content does not. The answer is the one a cold session gives.
    let fixture = Fixture::new("cache-restore");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let original = std::fs::read_to_string(repo.join("api/routes.py")).expect("read");
    let first = answers(&session, &repo);

    std::fs::write(repo.join("api/routes.py"), "x = 1\n").expect("write");
    assert_ne!(first, answers(&session, &repo));
    std::fs::write(repo.join("api/routes.py"), &original).expect("write");
    assert_eq!(first, answers(&session, &repo));
}

#[test]
fn two_trees_of_one_session_do_not_share_what_they_parsed() {
    let fixture = Fixture::new("cache-two");
    let a = fixture.repo("a");
    let b = fixture.repo("b");
    // Same relative paths, different content.
    std::fs::write(
        b.join("api/models.py"),
        "from django.db import models\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'purchase_orders'\n",
    )
    .expect("write");
    let session = session(vec![a.clone(), b.clone()]);

    let first_a = serde_json::to_string(&session.map(&a).expect("map")).expect("json");
    let first_b = serde_json::to_string(&session.map(&b).expect("map")).expect("json");
    let stats_b = session.last_analysis(&b).expect("analysed");
    assert_eq!(
        (stats_b.parsed, stats_b.reused),
        (2, 0),
        "the second tree starts cold: nothing of the first is reused"
    );
    assert_ne!(first_a, first_b);
    assert!(session.blast(&b, "purchase_orders").is_ok());
    assert!(
        session.blast(&a, "purchase_orders").is_err(),
        "the first tree does not gain the second tree's table"
    );
    assert_eq!(
        first_a,
        serde_json::to_string(&session.map(&a).expect("map")).expect("json")
    );
}

#[test]
fn a_refused_tree_is_never_analysed_or_remembered() {
    let fixture = Fixture::new("cache-refused");
    let granted = fixture.repo("granted");
    let other = fixture.repo("other");
    let session = session(vec![granted.clone()]);

    assert!(session.map(&other).is_err());
    assert_eq!(session.last_analysis(&other), None);
    session.map(&granted).expect("map");
    assert_eq!(session.last_analysis(&other), None);
}

#[test]
fn a_failed_analysis_leaves_nothing_behind() {
    let fixture = Fixture::new("cache-failure");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let good = answers(&session, &repo);

    // No supported source left: the analysis fails.
    let models = std::fs::read_to_string(repo.join("api/models.py")).expect("read");
    let routes = std::fs::read_to_string(repo.join("api/routes.py")).expect("read");
    std::fs::remove_file(repo.join("api/models.py")).expect("remove");
    std::fs::remove_file(repo.join("api/routes.py")).expect("remove");
    assert!(session.map(&repo).is_err(), "nothing to analyse");

    // The sources return. The next analysis starts cold and is correct.
    std::fs::write(repo.join("api/models.py"), models).expect("write");
    std::fs::write(repo.join("api/routes.py"), routes).expect("write");
    assert_eq!(answers(&session, &repo), good);
    assert_eq!(good, cold_answers(&repo));
}

#[test]
fn concurrent_questions_about_one_tree_all_get_the_cold_answer() {
    let fixture = Fixture::new("cache-concurrent");
    let repo = fixture.repo("granted");
    let expected = cold_answers(&repo);
    let session = std::sync::Arc::new(session(vec![repo.clone()]));

    let workers: Vec<_> = (0..8)
        .map(|_| {
            let session = std::sync::Arc::clone(&session);
            let repo = repo.clone();
            std::thread::spawn(move || answers(&session, &repo))
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().expect("no panic"), expected);
    }
}

#[test]
fn a_diff_uses_the_cache_and_still_sees_an_edit() {
    let fixture = Fixture::new("cache-diff");
    let before = fixture.repo("before");
    let after = fixture.repo("after");
    let session = session(vec![before.clone(), after.clone()]);

    let same = session.diff(&before, &after).expect("diff");
    assert_eq!((same.added, same.removed, same.changed), (0, 0, 0));

    std::fs::write(
        after.join("api/routes.py"),
        "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route('/api/orders')\ndef list_orders():\n    return []\n",
    )
    .expect("write");
    let edited = session.diff(&before, &after).expect("diff");
    assert!(edited.removed > 0, "the removed model access is reported");
    assert_eq!(session.last_analysis(&before).expect("analysed").parsed, 0);
}

// ── trace's bounds (#197) ───────────────────────────────────────────

/// The issue's dense module, three functions shy of it: each function
/// queries a model and calls every other. The server is long-lived, so the
/// walk must end, and must say it was cut.
#[test]
fn a_dense_trace_is_cut_at_the_path_limit_and_says_so() {
    use std::fmt::Write as _;

    let fixture = Fixture::new("dense-trace");
    let repo = fixture.root.join("dense");
    std::fs::create_dir_all(repo.join("app")).expect("create");
    std::fs::write(repo.join("app/__init__.py"), "").expect("write");
    std::fs::write(
        repo.join("app/models.py"),
        "from django.db import models\n\nclass Order(models.Model):\n    pass\n",
    )
    .expect("write");
    let mut svc = String::from("from .models import Order\n\n");
    for i in 0..12 {
        let _ = writeln!(svc, "def f{i}():\n    Order.objects.all()");
        for j in (0..12).filter(|j| *j != i) {
            let _ = writeln!(svc, "    f{j}()");
        }
        svc.push('\n');
    }
    std::fs::write(repo.join("app/svc.py"), svc).expect("write");
    let session = session(vec![repo.clone()]);

    let answer = session.trace(&repo, "f0", 10).expect("traces");
    assert!(answer.truncated);
    assert_eq!(
        answer.max_paths,
        Some(cartograph_graph::trace::DEFAULT_MAX_PATHS)
    );

    // A walk that was not cut carries neither key, as before.
    let small = fixture.repo("small");
    let session = self::session(vec![small.clone()]);
    let answer = session.trace(&small, "list_orders", 10).expect("traces");
    assert!(!answer.truncated);
    let text = serde_json::to_string(&answer).expect("serialises");
    assert!(
        !text.contains("truncated") && !text.contains("max_paths"),
        "{text}"
    );
}

/// A depth past the limit is refused, through the session and the tool,
/// before any analysis; the limit itself is accepted.
#[test]
fn a_depth_past_the_limit_is_refused_rather_than_walked() {
    let fixture = Fixture::new("deep-trace");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let limit = cartograph_graph::trace::MAX_DEPTH_LIMIT;

    let error = session
        .trace(&repo, "list_orders", limit + 1)
        .expect_err("refused");
    assert!(matches!(error, QueryError::Invalid(_)));
    assert!(refusal(&error).contains(&limit.to_string()));

    let error = dispatch(
        &session,
        "trace",
        &call(
            "trace",
            &serde_json::json!({
                "tree": repo.to_str().expect("UTF-8"),
                "symbol": "list_orders",
                "max_depth": 100_000,
            }),
        ),
    )
    .expect_err("refused");
    assert!(matches!(error, QueryError::Invalid(_)));

    let answer = session
        .trace(&repo, "list_orders", limit)
        .expect("the limit itself is accepted");
    assert_eq!(answer.max_depth, limit);
}

/// #205 and #207 through the MCP lookup, which is the CLI's: a table named
/// like its class is reached by its kind, and a `.\` file hint selects the
/// file.
#[test]
fn the_tools_select_a_table_by_its_kind_and_a_file_written_with_dot_backslash() {
    let fixture = Fixture::new("symbol-selection");
    let repo = fixture.root.join("granted");
    std::fs::create_dir_all(repo.join("app")).expect("create");
    std::fs::write(
        repo.join("app/models.py"),
        "from django.db import models\n\n\nclass Customer(models.Model):\n    class Meta:\n        db_table = \"Customer\"\n",
    )
    .expect("write");
    let session = session(vec![repo.clone()]);

    assert!(matches!(
        session.blast(&repo, "Customer").expect_err("ambiguous"),
        QueryError::NotFound(_)
    ));
    let table = session.blast(&repo, "table:Customer").expect("the table");
    assert_eq!(
        (table.target.name.as_str(), table.target.file.as_deref()),
        ("Customer", None)
    );
    let class = session
        .trace(&repo, ".\\app\\models.py:Customer", 10)
        .expect("the class");
    assert_eq!(class.from.file.as_deref(), Some("app/models.py"));
}

/// The MCP ambiguity and not-found messages say how to qualify, as the CLI's
/// hints do.
#[test]
fn the_tools_say_how_to_select_an_ambiguous_symbol() {
    let fixture = Fixture::new("symbol-advice");
    let repo = fixture.root.join("granted");
    std::fs::create_dir_all(repo.join("app")).expect("create");
    std::fs::write(
        repo.join("app/models.py"),
        "from django.db import models\n\n\nclass Customer(models.Model):\n    class Meta:\n        db_table = \"Customer\"\n",
    )
    .expect("write");
    let session = session(vec![repo.clone()]);

    let blast = refusal(&session.blast(&repo, "Customer").expect_err("ambiguous"));
    let trace = refusal(&session.trace(&repo, "Customer", 10).expect_err("ambiguous"));
    for message in [&blast, &trace] {
        assert!(message.contains("`file:name`"), "{message}");
        assert!(message.contains("`app/models.py:Customer`"), "{message}");
        assert!(message.contains("`table:Customer`"), "{message}");
    }

    let miscased = refusal(
        &session
            .blast(&repo, "Table:Customer")
            .expect_err("not found"),
    );
    assert!(miscased.contains("kind tokens are lowercase"), "{miscased}");
}

// ── a tree that was not read in full (#257) ─────────────────────────

/// A repository with a TypeScript caller, and one whose routes file holds a
/// byte that is not UTF-8.
fn read_and_unread(fixture: &Fixture) -> (PathBuf, PathBuf) {
    let trees = ["before", "after"].map(|name| {
        let repo = fixture.repo(name);
        std::fs::create_dir_all(repo.join("web")).expect("create");
        std::fs::write(
            repo.join("web/client.ts"),
            "export async function loadOrders() {\n  return fetch('/api/orders');\n}\n",
        )
        .expect("write");
        repo
    });
    let [before, after] = trees;
    let mut routes = std::fs::read(after.join("api/routes.py")).expect("read");
    routes.extend_from_slice(b"# caf\xe9\n");
    std::fs::write(after.join("api/routes.py"), routes).expect("write");
    (before, after)
}

fn answer(session: &Session, tool: &str, args: &serde_json::Value) -> serde_json::Value {
    let result = dispatch(session, tool, &call(tool, args)).expect("answers");
    let value = serde_json::to_value(&result).expect("serialises");
    serde_json::from_str(value["content"][0]["text"].as_str().expect("text")).expect("JSON")
}

#[test]
fn a_diff_over_an_unparsed_file_is_not_a_clean_comparison() {
    let fixture = Fixture::new("unparsed-diff");
    let (before, after) = read_and_unread(&fixture);
    let session = session(vec![before.clone(), after.clone()]);
    let (before, after) = (before.to_str().unwrap(), after.to_str().unwrap());

    let value = answer(
        &session,
        "diff",
        &serde_json::json!({ "before": before, "after": after }),
    );
    assert_eq!(value["removed"], 2, "{value:#}");
    let warning = value["warning"].as_str().expect("warned");
    assert!(
        warning.contains("incomplete") && warning.contains("in the after tree"),
        "{warning}"
    );
    assert_eq!(value["parsing"]["before"]["files_failed"], 0, "{value:#}");
    assert_eq!(
        value["parsing"]["after"],
        serde_json::json!({
            "files_failed": 1,
            "directories_not_listed": 0,
            "diagnostics": [{
                "file": "api/routes.py",
                "severity": "error",
                "kind": "NotUtf8",
                "message": "file is not valid UTF-8",
            }],
            "diagnostics_omitted": 0,
        }),
        "{value:#}"
    );

    // The other way round, the before tree is the one named.
    let value = answer(
        &session,
        "diff",
        &serde_json::json!({ "before": after, "after": before }),
    );
    let warning = value["warning"].as_str().expect("warned");
    assert!(warning.contains("in the before tree"), "{warning}");
    assert_eq!(value["parsing"]["before"]["files_failed"], 1, "{value:#}");
}

#[test]
fn every_answer_over_an_unparsed_file_says_so() {
    let fixture = Fixture::new("unparsed-answers");
    let (_, after) = read_and_unread(&fixture);
    let session = session(vec![after.clone()]);
    let tree = after.to_str().expect("UTF-8");

    for (tool, symbol) in [
        ("map", None),
        ("trace", Some("Order")),
        ("blast", Some("Order")),
    ] {
        let mut args = serde_json::json!({ "tree": tree });
        if let Some(symbol) = symbol {
            args["symbol"] = symbol.into();
        }
        let value = answer(&session, tool, &args);
        assert!(
            value["warning"].as_str().is_some_and(|w| w.contains("1 ")),
            "{tool}: {value:#}"
        );
        assert_eq!(value["parsing"]["files_failed"], 1, "{tool}: {value:#}");
        assert_eq!(
            value["parsing"]["diagnostics"][0]["file"], "api/routes.py",
            "{tool}: {value:#}"
        );
        if tool == "blast" {
            assert_eq!(value["dependents"], serde_json::json!([]));
        }
    }

    // A tool error is text alone, so the text names the file.
    for message in [
        refusal(&session.trace(&after, "loadOrders", 10).expect_err("none")),
        refusal(&session.blast(&after, "loadOrders").expect_err("none")),
    ] {
        assert!(message.contains("is in the graph"), "{message}");
        assert!(
            message.contains("api/routes.py (file is not valid UTF-8)"),
            "{message}"
        );
        assert!(
            !message.contains(fixture.root.to_str().expect("UTF-8")),
            "{message}"
        );
    }
}

/// The document of a tree read in full has neither key, and the map's own
/// fields stay at the top of it.
#[test]
fn an_answer_over_a_tree_read_in_full_carries_no_parsing_block() {
    let fixture = Fixture::new("parsed");
    let (before, _) = read_and_unread(&fixture);
    let session = session(vec![before.clone()]);
    let tree = before.to_str().expect("UTF-8");

    for (tool, args) in [
        ("map", serde_json::json!({ "tree": tree })),
        (
            "trace",
            serde_json::json!({ "tree": tree, "symbol": "loadOrders" }),
        ),
        (
            "blast",
            serde_json::json!({ "tree": tree, "symbol": "Order" }),
        ),
        ("diff", serde_json::json!({ "before": tree, "after": tree })),
    ] {
        let value = answer(&session, tool, &args);
        let keys = value.as_object().expect("an object");
        assert!(
            !keys.contains_key("warning") && !keys.contains_key("parsing"),
            "{tool}: {value:#}"
        );
        assert!(tool != "map" || keys.contains_key("totals"), "{value:#}");
    }
    let message = refusal(&session.trace(&before, "nowhere", 10).expect_err("none"));
    assert_eq!(message, "no symbol named `nowhere` is in the graph");
}

// ── what an answer cannot show (#299, #302, #303, #304) ─────────────

fn notes(value: &serde_json::Value) -> Vec<&str> {
    value["notes"]
        .as_array()
        .map(|notes| notes.iter().map(|n| n.as_str().expect("text")).collect())
        .unwrap_or_default()
}

#[test]
fn an_empty_list_of_dependents_is_not_offered_as_proof() {
    let fixture = Fixture::new("notes-empty");
    let (tree, _) = read_and_unread(&fixture);
    let session = session(vec![tree.clone()]);
    let ask = |symbol: &str| {
        answer(
            &session,
            "blast",
            &serde_json::json!({ "tree": tree.to_str().expect("UTF-8"), "symbol": symbol }),
        )
    };
    let empty = ask("loadOrders");
    assert_eq!(empty["dependents"], serde_json::json!([]));
    assert!(
        notes(&empty)[0].contains("does not prove there is none"),
        "{empty:#}"
    );
    assert!(notes(&ask("Order")).is_empty());
}

#[test]
fn an_answer_says_what_it_could_not_read_and_that_no_back_end_was_found() {
    let fixture = Fixture::new("notes-front");
    let tree = fixture.root.join("front");
    std::fs::create_dir_all(&tree).expect("create");
    for (name, text) in [
        (
            "web.ts",
            "export const load = () => fetch('/api/orders');\n",
        ),
        ("Page.vue", "<template></template>\n"),
        ("server.js", "module.exports = 1;\n"),
    ] {
        std::fs::write(tree.join(name), text).expect("write");
    }
    let session = session(vec![tree.clone()]);
    let value = answer(
        &session,
        "map",
        &serde_json::json!({ "tree": tree.to_str().expect("UTF-8") }),
    );
    let said = notes(&value);
    assert_eq!(said.len(), 2, "{value:#}");
    assert!(
        said[0].contains("1 .js, 1 .vue (language not supported)"),
        "{value:#}"
    );
    assert!(
        said[1].contains("No backend routes were found"),
        "{value:#}"
    );

    // An error is text alone, so the text says it, and why the name is absent.
    for error in [
        session.trace(&tree, "load", 10).expect_err("not a node"),
        session.blast(&tree, "load").expect_err("not a node"),
    ] {
        let message = refusal(&error);
        for expected in [
            "`load` is declared in the source (web.ts:1)",
            "1 .js, 1 .vue (language not supported)",
            "No backend routes were found",
        ] {
            assert!(message.contains(expected), "{message}");
        }
    }
}

// ── an argument of the wrong kind (#268) ────────────────────────────

/// Only an absent `max_depth` takes the default. Anything else that is not an
/// integer in range is refused with the range, before the tree is read.
#[test]
fn a_depth_that_is_not_an_integer_in_range_is_refused() {
    let fixture = Fixture::new("depth-kind");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let tree = repo.to_str().expect("UTF-8");

    for depth in [
        serde_json::json!("1"),
        serde_json::json!("501"),
        serde_json::json!(1.0),
        serde_json::json!(1.5),
        serde_json::json!(-1),
        serde_json::json!(501),
        serde_json::json!(u64::MAX),
        serde_json::json!(null),
        serde_json::json!(true),
        serde_json::json!([1]),
    ] {
        let args = serde_json::json!({
            "tree": tree, "symbol": "list_orders", "max_depth": depth,
        });
        let error = dispatch(&session, "trace", &call("trace", &args)).expect_err("refused");
        assert!(matches!(error, QueryError::Invalid(_)), "{depth}");
        assert_eq!(
            refusal(&error),
            "`max_depth` must be an integer from 0 to 500",
            "{depth}"
        );
    }
    assert_eq!(session.last_analysis(&repo), None, "nothing was analysed");

    for depth in [0, 1, 500] {
        let args = serde_json::json!({
            "tree": tree, "symbol": "list_orders", "max_depth": depth,
        });
        assert_eq!(answer(&session, "trace", &args)["max_depth"], depth);
    }
    let args = serde_json::json!({ "tree": tree, "symbol": "list_orders" });
    assert_eq!(
        answer(&session, "trace", &args)["max_depth"],
        cartograph_graph::trace::DEFAULT_MAX_DEPTH
    );
}

// ── which tree to ask about (#306) ──────────────────────────────────

fn text_of(session: &Session, tool: &str, args: &serde_json::Value) -> String {
    dispatch(session, tool, &call(tool, args)).map_or_else(
        |error| session.explain(&error),
        |result| {
            let value = serde_json::to_value(&result).expect("serialises");
            value["content"][0]["text"]
                .as_str()
                .expect("text")
                .to_owned()
        },
    )
}

/// With one granted tree a client that knows nothing gets an answer: leaving
/// `tree` out, naming it as the server does, and its path all ask the same.
#[test]
fn one_granted_tree_need_not_be_named() {
    let fixture = Fixture::new("optional");
    let repo = fixture.repo("granted");
    let session = session(vec![repo.clone()]);
    let path = repo.to_str().expect("UTF-8");

    for (tool, mut args) in [
        ("map", serde_json::json!({})),
        ("trace", serde_json::json!({ "symbol": "list_orders" })),
        ("blast", serde_json::json!({ "symbol": "orders" })),
    ] {
        let answer = text_of(&session, tool, &args);
        assert!(answer.starts_with('{'), "{tool}: {answer}");
        for tree in [path, "granted"] {
            args["tree"] = tree.into();
            assert_eq!(text_of(&session, tool, &args), answer, "{tool}");
        }
    }
}

/// A diff compares two trees, so neither may be left out: the granted tree
/// against itself would report that nothing changed.
#[test]
fn a_diff_never_guesses_a_tree() {
    let fixture = Fixture::new("diff-named");
    let session = session(vec![fixture.repo("granted")]);
    for args in [
        serde_json::json!({}),
        serde_json::json!({ "before": "granted" }),
        serde_json::json!({ "before": "granted", "after": null }),
    ] {
        let error = dispatch(&session, "diff", &call("diff", &args)).expect_err("refused");
        assert!(matches!(error, QueryError::Invalid(_)), "{error:?}");
        let message = refusal(&error);
        assert!(
            message.contains("compares two trees, and this session was granted one"),
            "{message}"
        );
    }
}

/// Two checkouts are asked about by folder name, in either position.
#[test]
fn several_granted_trees_are_told_apart_by_name() {
    let fixture = Fixture::new("named");
    let (before, after) = (fixture.repo("base"), fixture.repo("head"));
    std::fs::remove_file(after.join("api/routes.py")).expect("remove");
    let session = session(vec![before, after]);

    let one = text_of(
        &session,
        "diff",
        &serde_json::json!({ "before": "base", "after": "head" }),
    );
    let other = text_of(
        &session,
        "diff",
        &serde_json::json!({ "before": "head", "after": "base" }),
    );
    assert!(one.starts_with('{') && other.starts_with('{'), "{one}");
    assert_ne!(one, other);
    let refused = text_of(&session, "map", &serde_json::json!({ "tree": "elsewhere" }));
    assert!(refused.contains("`base` and `head`"), "{refused}");
}

/// The instructions, every schema and the refusal say what to pass, and none
/// of them says where the tree is or whose it is.
#[test]
fn a_client_is_told_what_to_pass_and_never_the_path_or_the_identity() {
    let place = if cfg!(windows) {
        r"C:\workspace\clients\acme-secret"
    } else {
        "/srv/clients/acme-secret"
    };
    let open = |names: &[&str]| {
        let trees = names.iter().map(|name| Path::new(place).join(name));
        Session::new(
            Grant::new("s3cr3t-identity-value", trees.collect())
                .authorize()
                .expect("grant"),
        )
    };
    for (names, shown) in [
        (vec!["shop"], vec![]),
        (vec!["base", "head"], vec!["`base`", "`head`"]),
        (vec!["base/shop", "head/shop"], vec!["`tree-1`", "`tree-2`"]),
    ] {
        let session = open(&names);
        let refused = [place, "s3cr3t-identity-value", "..", "no/such/tree"]
            .map(|tree| text_of(&session, "map", &serde_json::json!({ "tree": tree })));
        let offered = tools(&session);
        let schemas = offered
            .iter()
            .map(|tool| serde_json::to_string(&tool.input_schema).expect("JSON"));
        for text in refused
            .into_iter()
            .chain(schemas)
            .chain([instructions(&session)])
        {
            for name in &shown {
                assert!(text.contains(name), "{names:?}: {text}");
            }
            // One tree is not named: nothing needs its name.
            assert!(!shown.is_empty() || !text.contains("shop"), "{text}");
            assert!(!shown.is_empty() || text.contains("one"), "{text}");
            for leak in [
                "acme-secret",
                "clients",
                "workspace",
                "base/shop",
                "s3cr3t",
                "no/such",
            ] {
                assert!(!text.contains(leak), "{leak:?} in {text}");
            }
        }
    }
}

/// `tree` is required only when there is more than one it could mean; a diff
/// always needs both of its trees.
#[test]
fn the_schemas_require_a_tree_only_when_there_is_a_choice() {
    let required = |names: &[&str]| -> Vec<serde_json::Value> {
        tools(&session(names.iter().map(PathBuf::from).collect()))
            .iter()
            .map(|tool| tool.input_schema["required"].clone())
            .collect()
    };
    let json = |value: serde_json::Value| value.as_array().expect("a list").clone();
    assert_eq!(
        required(&["one"]),
        json(serde_json::json!([
            [],
            ["symbol"],
            ["symbol"],
            ["before", "after"]
        ]))
    );
    assert_eq!(
        required(&["one", "two"]),
        json(serde_json::json!([
            ["tree"],
            ["tree", "symbol"],
            ["tree", "symbol"],
            ["before", "after"]
        ]))
    );
}

/// The issue's table: the server started inside the folder with `.`, or with
/// its absolute path, and asked with the other.
#[test]
fn the_working_directory_is_one_tree_however_it_is_written() {
    let here = std::env::current_dir().expect("a working directory");
    let absolute = here.to_str().expect("UTF-8").to_owned();
    for (granted, asked) in [(".", absolute.as_str()), (absolute.as_str(), ".")] {
        let session = session(vec![PathBuf::from(granted)]);
        let tree = session.resolve(Some(asked)).expect("the same folder");
        // The grant's own spelling is what gets analysed.
        assert_eq!(tree.as_os_str(), granted);
        assert!(session.resolve(Some("..")).is_err());
        assert!(session.resolve(Some("src")).is_err());
    }
}

/// The pipeline repeats a relative path to the person who typed it. Here the
/// launcher typed it, so an error about a missing or empty tree must not.
#[test]
fn an_error_about_a_granted_tree_does_not_say_where_it_is() {
    let empty = Path::new("target").join(format!("cartograph-mcp-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).expect("create");
    let empty_name = empty.file_name().unwrap().to_str().unwrap().to_owned();
    let missing = PathBuf::from("../acme-client/secret/app");

    let alone = [&missing, &empty].map(|tree| {
        let session = session(vec![tree.clone()]);
        (text_of(&session, "map", &serde_json::json!({})), None)
    });
    let two = session(vec![missing.clone(), empty.clone()]);
    let named = [("app", empty_name.as_str()), (empty_name.as_str(), "app")].map(|(a, b)| {
        let args = serde_json::json!({ "before": a, "after": b });
        (text_of(&two, "diff", &args), Some(format!("`{a}`")))
    });
    std::fs::remove_dir_all(&empty).expect("remove");

    for (text, name) in alone.into_iter().chain(named) {
        assert!(text.contains("the granted tree"), "{text}");
        assert!(name.is_none_or(|name| text.contains(&name)), "{text}");
        for leak in ["acme", "secret", "../", "target/", r"target\"] {
            assert!(!text.contains(leak), "{leak:?} in {text}");
        }
    }
}

// ── what was held back (#317, #320, #322) ───────────────────────────────

/// Two trees that differ in where a client's base URL comes from.
fn a_base_url_that_moves(fixture: &Fixture) -> (PathBuf, PathBuf) {
    let server = "from fastapi import FastAPI\nfrom models import Order\napp = FastAPI()\n\n\
                  @app.get('/api/orders')\ndef list_orders(session):\n    \
                  return session.query(Order).all()\n";
    let models = "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
                  class Order(Base):\n    __tablename__ = 'orders'\n";
    let tree = |name: &str, base: &str| {
        let root = fixture.root.join(name);
        std::fs::create_dir_all(&root).expect("create");
        let client = format!(
            "import axios from 'axios';\nconst api = axios.create({{ baseURL: {base} }});\n\
             export const load = () => api.get('/orders');\n"
        );
        for (file, text) in [
            ("main.py", server),
            ("models.py", models),
            ("a.ts", &client),
        ] {
            std::fs::write(root.join(file), text).expect("write");
        }
        root
    };
    (tree("before", "'/api'"), tree("after", "process.env.API"))
}

#[test]
fn answers_say_which_refused_requests_may_add_to_them() {
    let fixture = Fixture::new("held-back");
    let (before, after) = a_base_url_that_moves(&fixture);
    let session = session(vec![before.clone(), after.clone()]);

    let blast = as_json(&session.blast(&after, "list_orders").expect("answers"));
    assert_eq!(blast["dependents"], serde_json::json!([]));
    assert_eq!(blast["refused"][0]["file"], "a.ts");
    assert_eq!(blast["refused"][0]["may_reach"][0], "list_orders");
    let note = blast["notes"][0].as_str().expect("a note");
    assert!(note.contains("Do not take it for unused"), "{note}");

    let blast = as_json(&session.blast(&before, "list_orders").expect("answers"));
    assert!(blast.get("refused").is_none(), "{blast}");

    let diff = as_json(&session.diff(&before, &after).expect("answers"));
    assert_eq!(
        (&diff["removed"], &diff["unproved"]),
        (&1.into(), &1.into())
    );
    let note = diff["notes"][0].as_str().expect("a note");
    assert!(note.contains("the request was refused: a.ts:3"), "{note}");
    let same = as_json(&session.diff(&before, &before).expect("answers"));
    assert!(same.get("unproved").is_none() && same.get("notes").is_none());
}

// ── what a diff found (#343) ────────────────────────────────────────────

/// A back end with one handler for each of `paths`, and a client that sends the
/// requests in `client`.
fn a_tree(fixture: &Fixture, name: &str, paths: &[&str], client: &str) -> PathBuf {
    let root = fixture.root.join(name);
    std::fs::create_dir_all(&root).expect("create");
    let mut server = "from fastapi import FastAPI\napp = FastAPI()\n".to_owned();
    for (number, path) in paths.iter().enumerate() {
        let _ = write!(
            server,
            "\n@app.get('{path}')\ndef h{number}():\n    return []\n"
        );
    }
    std::fs::write(root.join("main.py"), server).expect("write");
    std::fs::write(root.join("web.ts"), client).expect("write");
    root
}

#[test]
fn a_diff_says_what_was_removed_and_added() {
    let fixture = Fixture::new("diff-names");
    let paths = ["/api/orders", "/api/items"];
    let one = "export function load() {\n  fetch('/api/orders');\n}\n";
    let two = "export function load() {\n  fetch('/api/orders');\n  fetch('/api/items');\n}\n";
    let before = a_tree(&fixture, "before", &paths, two);
    let after = a_tree(&fixture, "after", &paths, one);
    let session = session(vec![before.clone(), after.clone()]);

    let removed = as_json(&session.diff(&before, &after).expect("answers"));
    assert_eq!(
        [
            &removed["added"],
            &removed["removed"],
            &removed["changed"],
            &removed["unchanged"]
        ],
        [0, 1, 0, 1],
        "{removed:#}"
    );
    let entries = removed["removed_relationships"].as_array().expect("a list");
    let [entry] = entries.as_slice() else {
        panic!("{removed:#}");
    };
    let end = |name: &str, file: &str| serde_json::json!({ "name": name, "kind": "function", "file": file });
    assert_eq!(entry["from"], end("load", "web.ts"));
    assert_eq!(entry["to"], end("h1", "main.py"));
    assert_eq!(
        (&entry["kind"], &entry["file"], &entry["line"]),
        (&"http-call".into(), &"web.ts".into(), &3.into())
    );
    assert_eq!(entry["provenance"], "RouteMatcher");
    assert!(entry["confidence"].is_number(), "{entry:#}");
    let evidence = entry["evidence"].as_str().expect("evidence");
    assert!(evidence.contains("/api/items"), "{evidence}");
    assert!(entry.get("unproved").is_none(), "{entry:#}");
    for absent in ["added_relationships", "changed_relationships", "notes"] {
        assert!(removed.get(absent).is_none(), "{absent}: {removed:#}");
    }

    let added = as_json(&session.diff(&after, &before).expect("answers"));
    assert_eq!(added["added"], 1);
    assert_eq!(added["added_relationships"][0], *entry);
    assert!(added.get("removed_relationships").is_none(), "{added:#}");

    let same = as_json(&session.diff(&before, &before).expect("answers"));
    for absent in ["added", "removed", "changed"] {
        assert_eq!(same[absent], 0);
        assert!(same.get(format!("{absent}_relationships")).is_none());
    }
}

#[test]
fn a_diff_says_how_a_relationship_changed() {
    let fixture = Fixture::new("diff-changed");
    let ask = |path: &str| format!("export const load = () => fetch('{path}');\n");
    let before = a_tree(&fixture, "before", &["/api/orders"], &ask("/api/orders"));
    let after = a_tree(&fixture, "after", &["/api/items"], &ask("/api/items"));
    let session = session(vec![before.clone(), after.clone()]);

    let answer = as_json(&session.diff(&before, &after).expect("answers"));
    assert_eq!(answer["changed"], 1, "{answer:#}");
    let entry = &answer["changed_relationships"][0];
    assert_eq!(entry["fields"], serde_json::json!(["http-contract"]));
    assert_eq!(entry["from"]["name"], "load");
    assert_eq!(entry["to"]["name"], "h0");
    for (side, path) in [("before", "/api/orders"), ("after", "/api/items")] {
        let evidence = entry[side]["evidence"].as_str().expect("evidence");
        assert!(evidence.contains(path), "{side}: {evidence}");
        assert_eq!(entry[side]["file"], "web.ts");
    }
}

/// What rests on a default is marked in every answer, with one note (#328), and
/// an answer about anything else is as it was.
#[test]
fn an_answer_marks_what_rests_on_a_default() {
    let fixture = Fixture::new("defaults");
    let tree = |name: &str, prefix: &str| {
        let root = a_tree(&fixture, name, &["/health"], "");
        let server = format!(
            "from fastapi import APIRouter, FastAPI\nfrom config import settings\n\
             app = FastAPI()\nusers = APIRouter()\n\n@users.get('/users')\n\
             def read_users():\n    return []\n\n\
             app.include_router(users, prefix={prefix})\n"
        );
        let config = "from pydantic_settings import BaseSettings\n\n\
                      class Settings(BaseSettings):\n    API: str = '/v1'\n\n\
                      settings = Settings()\n";
        let client = "export const load = () => fetch('/v1/users');\n";
        for (file, text) in [
            ("main.py", server.as_str()),
            ("config.py", config),
            ("web.ts", client),
        ] {
            std::fs::write(root.join(file), text).expect("write");
        }
        root
    };
    let (literal, setting) = (tree("literal", "'/v1'"), tree("setting", "settings.API"));
    let session = session(vec![literal.clone(), setting.clone()]);
    let ask = |tool: &str, tree: &Path| {
        let symbol = if tool == "blast" {
            "read_users"
        } else {
            "load"
        };
        let args = if tool == "map" {
            serde_json::json!({ "tree": tree })
        } else {
            serde_json::json!({ "tree": tree, "symbol": symbol })
        };
        answer(&session, tool, &args)
    };
    for tool in ["map", "trace", "blast"] {
        let said = ask(tool, &setting);
        let about: Vec<&str> = notes(&said)
            .into_iter()
            .filter(|note| note.contains("a default that the code states"))
            .collect();
        assert_eq!(about.len(), 1, "{tool}: {said:#}");
        let without = ask(tool, &literal).to_string();
        assert!(!without.contains("default"), "{tool}: {without}");
    }
    let hop = &ask("trace", &setting)["steps"][0];
    assert_eq!(hop["prefix_defaults"][0]["setting"], "settings.API");
    assert_eq!(hop["prefix_defaults"][0]["value"], "/v1");
    assert_eq!(
        ask("blast", &setting)["dependents"][0]["rests_on_default"],
        true
    );

    let changed = as_json(&session.diff(&literal, &setting).expect("answers"));
    let entry = &changed["changed_relationships"][0];
    assert!(
        entry["before"].get("prefix_defaults").is_none(),
        "{entry:#}"
    );
    assert_eq!(entry["after"]["prefix_defaults"][0]["file"], "config.py");
    assert_eq!(notes(&changed).len(), 1, "{changed:#}");
}

/// Thirty removed: all counted, twenty-five listed, and the note says so.
#[test]
fn a_long_list_is_cut_and_says_so() {
    let fixture = Fixture::new("diff-long");
    let paths: Vec<String> = (0..30).map(|n| format!("/api/r{n}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let sent = |count: usize| {
        let calls: Vec<String> = paths[..count]
            .iter()
            .map(|path| format!("  fetch('{path}');"))
            .collect();
        format!("export function load() {{\n{}\n}}\n", calls.join("\n"))
    };
    let trees = [0, 5, 30].map(|n| a_tree(&fixture, &format!("t{n}"), &paths, &sent(n)));
    let session = session(trees.to_vec());

    for (before, after, which) in [(2, 0, "removed"), (0, 2, "added")] {
        let answer = as_json(
            &session
                .diff(&trees[before], &trees[after])
                .expect("answers"),
        );
        assert_eq!(answer[which], 30);
        let listed = answer[format!("{which}_relationships")].as_array();
        assert_eq!(listed.map(Vec::len), Some(25));
        assert_eq!(
            notes(&answer),
            [format!(
                "25 of 30 {which} relationships are listed; `cartograph diff` lists them all."
            )]
        );
    }
    let answer = as_json(&session.diff(&trees[2], &trees[1]).expect("answers"));
    let listed = answer["removed_relationships"].as_array();
    assert_eq!(listed.map(Vec::len), Some(25), "exactly the limit");
    assert!(answer.get("notes").is_none(), "{answer:#}");
}

/// Long names: the lists together stay short enough for a client to take, each
/// has its share, and the counts are still of everything.
#[test]
fn long_entries_shorten_the_lists() {
    let fixture = Fixture::new("diff-size");
    let long = "organisation-member-invitations-".repeat(4);
    let paths: Vec<String> = (0..90).map(|n| format!("/api/{long}{n}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let sent = |own: std::ops::Range<usize>, options: &str| {
        let mut client = String::new();
        for n in own.chain(60..90) {
            let options = if n < 60 { "" } else { options };
            let _ = writeln!(
                client,
                "export const load{n} = () => fetch('{}'{options});",
                paths[n]
            );
        }
        client
    };
    let before = a_tree(&fixture, "before", &paths, &sent(0..30, ""));
    let after = a_tree(
        &fixture,
        "after",
        &paths,
        &sent(30..60, ", { method: 'GET' }"),
    );
    let session = session(vec![before.clone(), after.clone()]);

    let answer = as_json(&session.diff(&before, &after).expect("answers"));
    let mut lengths = Vec::new();
    for which in ["added", "removed", "changed"] {
        assert_eq!(answer[which], 30);
        let listed = answer[format!("{which}_relationships")].as_array();
        let length = listed.expect("a list").len();
        assert!(
            notes(&answer).contains(&format!(
                "{length} of 30 {which} relationships are listed; `cartograph diff` lists them all."
            ).as_str()),
            "{:?}",
            notes(&answer)
        );
        lengths.push(length);
    }
    let (least, most) = (lengths.iter().min(), lengths.iter().max());
    assert!(least >= Some(&5) && most < Some(&25), "{lengths:?}");
    let size = serde_json::to_string_pretty(&answer).expect("text").len();
    assert!(size < 40_000, "{size} characters");
}

/// What the after tree may still have comes after what it does not, with why,
/// and the note about it stays the first.
#[test]
fn what_is_only_no_longer_proved_comes_last_in_the_list() {
    let fixture = Fixture::new("diff-unproved");
    let client = |base: &str, rest: &str| {
        format!(
            "import axios from 'axios';\nconst api = axios.create({{ baseURL: {base} }});\n\
             export const a = () => api.get('/orders');\n{rest}"
        )
    };
    let paths = ["/api/orders", "/api/items"];
    let gone = "export const z = () => fetch('/api/items');\n";
    let before = a_tree(&fixture, "before", &paths, &client("'/api'", gone));
    let after = a_tree(&fixture, "after", &paths, &client("process.env.API", ""));
    let session = session(vec![before.clone(), after.clone()]);

    let answer = as_json(&session.diff(&before, &after).expect("answers"));
    assert_eq!(
        (&answer["removed"], &answer["unproved"]),
        (&2.into(), &1.into())
    );
    let listed = answer["removed_relationships"].as_array().expect("a list");
    assert_eq!(listed[0]["from"]["name"], "z", "{answer:#}");
    assert!(listed[0].get("unproved").is_none());
    assert_eq!(listed[1]["from"]["name"], "a");
    assert_eq!(listed[1]["unproved"]["reason"], "refused-request");
    assert!(
        notes(&answer)[0].starts_with("No longer proved"),
        "{answer:#}"
    );
}

/// The separator of an identity is escaped inside it, and shown as written.
#[test]
fn a_name_with_a_separator_in_it_is_shown_as_it_is() {
    let fixture = Fixture::new("diff-separator");
    let trees = ["before", "after"].map(|name| {
        let root = fixture.repo(name);
        let table = if name == "before" { "a|b%7C" } else { "other" };
        std::fs::write(
            root.join("api/models.py"),
            format!(
                "from django.db import models\n\nclass Order(models.Model):\n    \
                 class Meta:\n        db_table = '{table}'\n"
            ),
        )
        .expect("write");
        root
    });
    let session = session(trees.to_vec());
    let answer = as_json(&session.diff(&trees[0], &trees[1]).expect("answers"));
    let removed = &answer["removed_relationships"][0];
    assert_eq!(removed["to"]["name"], "a|b%7C", "{answer:#}");
    assert!(removed["to"].get("file").is_none(), "{removed:#}");
}

// ── an argument the tool does not have (#343) ───────────────────────────

#[test]
fn an_argument_a_tool_does_not_have_is_refused() {
    let fixture = Fixture::new("unknown-argument");
    let trees = vec![fixture.repo("before"), fixture.repo("after")];
    let session = session(trees.clone());

    for (tool, args, expected) in [
        (
            "map",
            serde_json::json!({ "tree": "before", "symbol": "" }),
            "`map` takes no argument `symbol`; it takes `tree`.",
        ),
        (
            "trace",
            serde_json::json!({ "tree": "before", "symbol": "Order", "depth": 1 }),
            "`trace` takes no argument `depth`; it takes `max_depth`, `symbol` and `tree`.",
        ),
        (
            "blast",
            serde_json::json!({ "tree": "before", "symbol": "Order", "exclude_tests": true }),
            "`blast` takes no argument `exclude_tests`; it takes `symbol` and `tree`.",
        ),
        (
            "diff",
            serde_json::json!({ "before": "before", "after": "after", "tree": null }),
            "`diff` takes no argument `tree`; it takes `after` and `before`.",
        ),
        // Before a missing argument, and before a tree that was not granted.
        (
            "blast",
            serde_json::json!({ "tree": "elsewhere", "name": "Order", "Symbol": "Order" }),
            "`blast` takes no argument `Symbol` or `name`; it takes `symbol` and `tree`.",
        ),
        (
            "map",
            serde_json::json!({ "a": 1, "b": 1, "c": 1, "d": 1, "e": 1, "f": 1, "g": 1 }),
            "`map` takes no argument `a`, `b`, `c`, `d` or `e` (and 2 more); it takes `tree`.",
        ),
    ] {
        let error = dispatch(&session, tool, &call(tool, &args)).expect_err("refused");
        assert!(matches!(error, QueryError::Invalid(_)), "{error:?}");
        assert_eq!(refusal(&error), format!("{expected} Nothing was analysed."));
    }
    for tree in &trees {
        assert_eq!(session.last_analysis(tree), None, "nothing was analysed");
    }
}

/// A client can read from the schema what is refused.
#[test]
fn every_schema_names_all_the_arguments_its_tool_takes() {
    for tool in tools(&session(vec![PathBuf::from("one")])) {
        assert_eq!(
            tool.input_schema["additionalProperties"], false,
            "{}",
            tool.name
        );
    }
}

/// No arguments at all, which is not an empty object, is still a question.
#[test]
fn a_call_without_arguments_is_answered() {
    let fixture = Fixture::new("no-arguments");
    let session = session(vec![fixture.repo("granted")]);
    let bare = CallToolRequestParams::new("map");
    assert!(dispatch(&session, "map", &bare).is_ok());
}

fn as_json(answer: &impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(answer).expect("serialises")
}

/// Two services with a `users` table each have one in the graph (#327).
#[test]
fn a_blast_says_that_several_models_name_the_table() {
    let fixture = Fixture::new("named-by");
    let tree = fixture.root.join("tree");
    for class in ["ShopUser", "CrmUser"] {
        let folder = tree.join(class);
        std::fs::create_dir_all(&folder).expect("create");
        let source = format!(
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
             class {class}(Base):\n    __tablename__ = 'users'\n"
        );
        std::fs::write(folder.join("models.py"), source).expect("write");
    }
    let session = session(vec![tree.clone()]);
    let blast = as_json(&session.blast(&tree, "table:users").expect("answers"));
    let said = notes(&blast)[0];
    assert!(
        said.starts_with("`users` is named by 2 models: CrmUser (CrmUser/models.py:3), ShopUser"),
        "{said}"
    );
    assert!(said.ends_with("ask `blast` about its model."), "{said}");
    assert_eq!(blast["dependents"].as_array().map(Vec::len), Some(2));
    let one = as_json(&session.blast(&tree, "ShopUser").expect("answers"));
    assert!(
        notes(&one).iter().all(|note| !note.contains("is named by")),
        "{one}"
    );
}

/// One that names it alone and was refused is said too, and not advised.
#[test]
fn a_blast_says_that_the_model_that_names_the_table_was_refused() {
    let fixture = Fixture::new("named-by-refused");
    let tree = fixture.root.join("tree");
    let user = |table: &str| {
        format!(
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
             class User(Base):\n    __tablename__ = '{table}'\n"
        )
    };
    for (folder, source) in [
        ("crm", user("users") + "class Admin(User): pass\n"),
        ("shop", user("accounts")),
    ] {
        std::fs::create_dir_all(tree.join(folder)).expect("create");
        std::fs::write(tree.join(folder).join("models.py"), source).expect("write");
    }
    let session = session(vec![tree.clone()]);
    let blast = as_json(&session.blast(&tree, "table:users").expect("answers"));
    assert_eq!(
        notes(&blast)[0],
        "`users` is named by the model User (crm/models.py:3), which was refused because another \
         model class has the same name, so what uses it is not listed."
    );
}
