//! Issue #326, through the real pipeline: a flask-restx route is joined to the
//! path the application serves it on, by the methods its class defines, or is
//! refused as an unresolved mount. The projects are in `flask_restx/cases.txt`.
//!
//! The library was not at hand when these were written. What it serves is as
//! known from its source, not checked against a running copy; what Flask makes
//! of the resulting URLs was checked on Flask 3.0.3.

use std::path::{Path, PathBuf};

use cartograph_pipeline::pipeline::{self, Options};
use cartograph_resolver::{MatchResult, NormalizationNote};

const CASES: &str = include_str!("flask_restx/cases.txt");

const IMPORTS: &str = "from flask import Flask, Blueprint\n\
                       from flask_restx import Api, Namespace, Resource\n";

/// A throwaway repository, removed when the test finishes.
struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(case: usize) -> Self {
        let name = format!("cartograph-flask-restx-{case}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp repository");
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("a file is in a directory"))
            .expect("create directory");
        std::fs::write(path, contents).expect("write source");
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `:: Me(get, post) = ns.route('/me')` as the source it stands for.
fn resource(line: &str) -> Option<String> {
    let (class, decorator) = line.strip_prefix(":: ")?.split_once(" = ")?;
    let (name, methods) = class.strip_suffix(')')?.split_once('(')?;
    let mut source = format!("@{decorator}\nclass {name}(Resource):\n");
    for method in methods.split(", ") {
        source.push_str("    def ");
        source.push_str(method);
        source.push_str("(self): return {}\n");
    }
    Some(source)
}

/// What came of a request, as the cases write it.
fn outcome(result: &MatchResult) -> String {
    if let Some(edge) = result.accepted() {
        return edge.route.provenance.handler.clone().unwrap_or_default();
    }
    let unknown = NormalizationNote::MountPrefixUnknown;
    let mut candidates = result.candidates.iter();
    if candidates.any(|c| c.route.notes.contains(&unknown)) {
        "refused".to_owned()
    } else {
        "-".to_owned()
    }
}

#[test]
fn every_request_comes_to_what_the_cases_say() {
    let (_, cases) = CASES.split_once("\n### ").expect("there are cases");
    let mut wrong = Vec::new();
    let mut requests = 0;
    for (number, case) in cases.split("\n### ").enumerate() {
        let (name, text) = case.split_once('\n').expect("a case has a project");
        let repo = TempRepo::new(number);
        let (mut file, mut source) = ("app.py", IMPORTS.to_owned());
        let mut expected = Vec::new();
        for line in text.lines() {
            if let Some(path) = line.strip_prefix("--- ") {
                repo.write(file, &source);
                (file, source) = (path, String::new());
            } else if let Some(request) = line.strip_prefix("? ") {
                let (request, to) = request.rsplit_once(' ').expect("what it comes to");
                expected.push((request, to));
            } else if let Some(resource) = resource(line) {
                source.push_str(&resource);
            } else {
                source.push_str(line);
                source.push('\n');
            }
        }
        repo.write(file, &source);
        let client: String = expected
            .iter()
            .enumerate()
            .map(|(n, (request, _))| match request.split_once(' ') {
                Some((method, path)) => {
                    format!(
                        "export const c{n} = () => fetch('{path}', {{ method: '{method}' }});\n"
                    )
                }
                None => format!("export const c{n} = () => fetch('{request}');\n"),
            })
            .collect();
        repo.write("web/client.ts", &client);
        let analysis = pipeline::run(Path::new(&repo.root), Options { quiet: true })
            .expect("the tree analyses");
        assert_eq!(analysis.results.len(), expected.len(), "{name}");
        for (n, (request, to)) in expected.iter().enumerate() {
            requests += 1;
            let line = u32::try_from(n + 1).expect("few requests");
            let found = analysis
                .results
                .iter()
                .find(|r| r.client.provenance.span.start_line == line)
                .map(outcome);
            if found.as_deref() != Some(*to) {
                wrong.push(format!("{name}: {request}: {to}, but found {found:?}"));
            }
        }
    }
    assert!(requests > 150, "only {requests} requests were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
