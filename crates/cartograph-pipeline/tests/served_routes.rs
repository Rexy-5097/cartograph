//! Which route serves a request when several fit, or when one that may serve it
//! was not read (#323, #343), as tables: see `served_routes/cases.txt`, and
//! `class_views.txt` for the methods of class-based views.

use std::fmt::Write as _;
use std::path::PathBuf;

use cartograph_pipeline::pipeline::{self, Options};
use cartograph_resolver::{MatchResult, MatchStatus};

const CASES: [&str; 2] = [
    include_str!("served_routes/cases.txt"),
    include_str!("served_routes/class_views.txt"),
];

/// Where the requests are written when a case does not say.
const CLIENT: &str = "web/client.ts";

/// One `=>` line: a request, and what it must come to.
struct Request<'a> {
    file: &'a str,
    /// One-based, in `file`.
    line: usize,
    written: &'a str,
    expected: &'a str,
}

/// `GET /api/orders/${id}` as a call; `?` for a method that is not known, and
/// `-` for a `fetch` that is given only the address.
fn call(request: &str) -> String {
    let (method, path) = request.split_once(' ').expect("a method and a path");
    let options = match method {
        "-" => String::new(),
        "?" => ", options".to_owned(),
        method => format!(", {{ method: '{method}' }}"),
    };
    format!("export const call = (id, options) => fetch(`{path}`{options});\n")
}

/// What was decided: `exact list_orders`, `ambiguous`, or the reason of a
/// refusal.
fn decided(result: &MatchResult) -> String {
    let word = match result.status {
        MatchStatus::Exact => "exact",
        MatchStatus::Strong => "strong",
        MatchStatus::Ambiguous => "ambiguous",
        MatchStatus::NoMatch => "no-match",
        _ => return format!("{:?}", result.unsupported_reason.expect("a reason")),
    };
    result.accepted().map_or_else(
        || word.to_owned(),
        |candidate| {
            let handler = candidate.route.provenance.handler.as_deref();
            format!("{word} {}", handler.unwrap_or("no handler"))
        },
    )
}

#[test]
fn every_request_comes_to_what_the_table_says() {
    let root = std::env::temp_dir().join(format!("cartograph-served-{}", std::process::id()));
    let mut wrong = String::new();
    let mut count = 0;
    let cases = CASES.iter().flat_map(|table| {
        let (_, cases) = table.split_once("\n### ").expect("there are cases");
        cases.split("\n### ")
    });
    for (number, case) in cases.enumerate() {
        let (name, body) = case.split_once('\n').expect("a case has files");
        let directory = root.join(number.to_string());
        let mut files: Vec<(&str, String)> = Vec::new();
        let mut requests: Vec<Request<'_>> = Vec::new();
        for line in body.lines() {
            if let Some(path) = line.strip_prefix("--- ") {
                files.push((path.trim(), String::new()));
            } else if let Some(request) = line.strip_prefix("=> ") {
                let (file, request) = match request.strip_prefix("in ") {
                    Some(rest) => rest.split_once(' ').expect("a file and a request"),
                    None => (CLIENT, request),
                };
                let (written, expected) = request.split_once(" = ").expect("an answer");
                let line = 1 + requests.iter().filter(|r| r.file == file).count();
                requests.push(Request {
                    file,
                    line,
                    written: written.trim(),
                    expected: expected.trim(),
                });
            } else if let Some((_, source)) = files.last_mut() {
                source.push_str(line);
                source.push('\n');
            }
        }
        for request in &requests {
            let index = files.iter().position(|(path, _)| *path == request.file);
            let index = index.unwrap_or_else(|| {
                files.push((request.file, String::new()));
                files.len() - 1
            });
            files[index].1.push_str(&call(request.written));
        }
        for (path, source) in &files {
            let path: PathBuf = directory.join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder is made");
            std::fs::write(path, source).expect("a file is written");
        }
        let results = pipeline::run(&directory, Options { quiet: true })
            .expect("the project analyses")
            .results;
        for request in &requests {
            count += 1;
            let result = results.iter().find(|result| {
                let written = &result.client.provenance;
                written.file == request.file && written.span.start_line as usize == request.line
            });
            let found = result.map_or_else(|| "not read".to_owned(), decided);
            if found != request.expected {
                let _ = writeln!(
                    wrong,
                    "{name}: {} is {found}, not {}",
                    request.written, request.expected
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(count > 100, "only {count} requests were read");
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// The node a request to a registered route ends at: the declaration that the
/// call names, or the route when it is not known which that is.
#[test]
fn a_registered_handler_is_followed_to_its_declaration() {
    let files = [
        (
            "main.py",
            "from fastapi import FastAPI\nimport handlers\nfrom handlers import latest\n\
             app = FastAPI()\ndef stats(): ...\ndef twice(): ...\ndef twice(): ...\n\
             def add(app, given):\n    app.add_api_route('/given', given)\n\
             def given(): ...\n\
             app.add_api_route('/stats', stats)\napp.add_api_route('/latest', latest)\n\
             app.add_api_route('/first', handlers.first)\napp.add_api_route('/twice', twice)\n\
             app.add_url_rule('/view', view_func=handlers.View.as_view('view'))\n\
             class Own:\n    def __init__(self):\n        app.add_api_route('/own', self.mine)\n    def mine(self): ...\n",
        ),
        (
            "handlers.py",
            "def latest(): ...\ndef first(): ...\nclass View: ...\n",
        ),
        (
            "web/client.ts",
            "export const a = () => [fetch('/given'), fetch('/stats'), fetch('/latest'), fetch('/first'), fetch('/twice'), fetch('/view'), fetch('/own')];\n",
        ),
    ];
    let root = std::env::temp_dir().join(format!("cartograph-registered-{}", std::process::id()));
    for (path, source) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder is made");
        std::fs::write(path, source).expect("a file is written");
    }
    let analysis = pipeline::run(&root, Options { quiet: true }).expect("the project analyses");
    let _ = std::fs::remove_dir_all(&root);
    let mut targets: Vec<String> = analysis
        .graph
        .edges()
        .filter_map(|edge| analysis.graph.node(edge.target()))
        .map(|node| {
            let file = node.location().map_or("", |location| location.file());
            format!("{:?} {} {file}", node.kind(), node.name())
        })
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [
            "Class View handlers.py",
            "Function Own.mine main.py",
            "Function first handlers.py",
            "Function latest handlers.py",
            "Function stats main.py",
            "Route UNKNOWN /given main.py",
            "Route UNKNOWN /twice main.py",
        ]
    );
}
