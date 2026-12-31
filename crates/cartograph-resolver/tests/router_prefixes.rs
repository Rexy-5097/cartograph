//! Issue #328: what a router prefix that is no string literal comes to. Each
//! case of `router_prefixes/*.txt` is a project; its last lines give a prefix as
//! it is written and what it must be read as.

use cartograph_core::DefaultKind;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{ModuleIndex, PrefixResolution, RouterIndex};

const CONSTANTS: &str = include_str!("router_prefixes/constants.txt");
const DEFAULTS: &str = include_str!("router_prefixes/defaults.txt");

/// What stands before the text of `main.py`.
const HEAD: &str = "from fastapi import APIRouter, FastAPI\napp = FastAPI()\nr = APIRouter()\n\
                    @r.get('/x')\ndef x(): ...\n";

fn analyses(files: &[(String, String)]) -> Vec<FileAnalysis> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let read = files.iter().map(|(path, source)| {
        analyzer
            .analyze_source(path, source)
            .expect("a supported source file")
    });
    read.collect()
}

/// What the first route of `main.py` is served under, in the words of the cases.
fn outcome(files: &[(String, String)]) -> String {
    let files = analyses(files);
    let routers = RouterIndex::build(&files, &ModuleIndex::build(&files));
    let main = files.iter().find(|f| f.path == "main.py").expect("main.py");
    let route = &main.routes[0];
    let found: Vec<_> = routers.prefixes_for_route("main.py", route).collect();
    let reason = match found.as_slice() {
        [
            PrefixResolution::Known {
                prefix, rests_on, ..
            },
        ] => {
            let defaults = rests_on.iter().map(|default| {
                let kind = match default.kind {
                    DefaultKind::Setting => "",
                    DefaultKind::EnvironmentVariable => ", variable",
                    DefaultKind::Attribute => ", attribute",
                    DefaultKind::Argument => ", argument",
                    _ => ", another",
                };
                format!(" if {}{kind}", default.short())
            });
            return format!("{prefix:?}{}", defaults.collect::<String>());
        }
        [PrefixResolution::Unresolved { reason, .. }] => reason,
        other => panic!("{other:?}"),
    };
    let reason = reason
        .strip_prefix("`r` is included with a prefix ")
        .unwrap_or(reason);
    match routers.conditional_prefix_for_route("main.py", route) {
        Some(PrefixResolution::Known { prefix, .. }) => format!("maybe {prefix:?}, {reason}"),
        _ => format!("refused, {reason}"),
    }
}

/// The project with the prefix `written` in place of `HERE`, or in a last line.
fn project(text: &[&str], written: &str) -> Vec<(String, String)> {
    let mount = format!("app.include_router(r, prefix={written})");
    let mut files = vec![("main.py".to_owned(), HEAD.to_owned())];
    let mut placed = false;
    for line in text {
        if let Some(path) = line.strip_prefix("--- ") {
            files.push((path.to_owned(), String::new()));
            continue;
        }
        let (_, source) = files.last_mut().expect("main.py is the first");
        placed |= line.contains("HERE");
        source.push_str(&line.replace("HERE", &mount));
        source.push('\n');
    }
    if !placed {
        let (_, main) = &mut files[0];
        main.push_str(&mount);
        main.push('\n');
    }
    files
}

fn check(cases: &str, at_least: usize) {
    let (_, cases) = cases.split_once("\n### ").expect("there are cases");
    let (mut wrong, mut read) = (Vec::new(), 0);
    for case in cases.split("\n### ") {
        let (name, text) = case.split_once('\n').expect("a case has a project");
        let (expected, text): (Vec<_>, Vec<_>) =
            text.lines().partition(|line| line.starts_with("? "));
        assert!(!expected.is_empty(), "{name} expects nothing");
        for line in expected {
            let (written, comes_to) = line[2..].split_once(" => ").expect("what it comes to");
            let found = outcome(&project(&text, written));
            read += 1;
            if found != comes_to {
                wrong.push(format!(
                    "{name}: {written}\n  wanted {comes_to}\n  found  {found}"
                ));
            }
        }
    }
    assert!(read >= at_least, "only {read} prefixes were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_constant_is_a_prefix_when_the_code_proves_it() {
    check(CONSTANTS, 60);
}

#[test]
fn a_default_is_a_prefix_that_says_what_it_rests_on() {
    check(DEFAULTS, 90);
}

/// Every place that takes a prefix, with a constant in it. The first route of
/// each is the one asked about.
#[test]
fn every_kind_of_mount_takes_a_constant() {
    let config = ("config.py".to_owned(), "API = '/api'\n".to_owned());
    for (source, served_under) in [
        (
            "from fastapi import APIRouter, FastAPI\nfrom config import API\napp = FastAPI()\n\
             r = APIRouter(prefix=API)\n@r.get('/x')\ndef x(): ...\napp.include_router(r)\n",
            "\"/api\"",
        ),
        (
            "from fastapi import FastAPI\nfrom config import API\napp = FastAPI()\n\
             sub = FastAPI()\n@sub.get('/x')\ndef x(): ...\napp.mount(API + '/', sub)\n",
            "\"/api\"",
        ),
        (
            "from flask import Blueprint, Flask\nfrom config import API\napp = Flask(__name__)\n\
             b = Blueprint('b', __name__, url_prefix=API)\n@b.route('/x')\ndef x(): ...\n\
             app.register_blueprint(b)\n",
            "\"/api\"",
        ),
        (
            "from flask import Blueprint, Flask\nfrom config import API\napp = Flask(__name__)\n\
             b = Blueprint('b', __name__, url_prefix='/own')\n@b.route('/x')\ndef x(): ...\n\
             app.register_blueprint(b, url_prefix=API)\n",
            "\"/api\"",
        ),
        // What the registration states replaces the blueprint's own.
        (
            "from flask import Blueprint, Flask\nfrom config import API\napp = Flask(__name__)\n\
             b = Blueprint('b', __name__, url_prefix=make())\n@b.route('/x')\ndef x(): ...\n\
             app.register_blueprint(b, url_prefix=API)\n",
            "\"/api\"",
        ),
        (
            "from flask import Flask\nfrom flask_restx import Api, Namespace\n\
             from config import API\napp = Flask(__name__)\napi = Api(app, prefix=API)\n\
             ns = Namespace('n')\n@ns.route('/x')\nclass X(Resource):\n    def get(self): ...\n\
             api.add_namespace(ns)\n",
            "\"/api/n\"",
        ),
        (
            "from flask import Flask\nfrom flask_restx import Api, Namespace\n\
             from config import API\napp = Flask(__name__)\napi = Api(app)\n\
             ns = Namespace('n', path=API)\n@ns.route('/x')\nclass X(Resource):\n    def get(self): ...\n\
             api.add_namespace(ns)\n",
            "\"/api\"",
        ),
        (
            "from flask import Flask\nfrom flask_restx import Api, Namespace\n\
             from config import API\napp = Flask(__name__)\napi = Api(app)\n\
             ns = Namespace('n')\n@ns.route('/x')\nclass X(Resource):\n    def get(self): ...\n\
             api.add_namespace(ns, path=API)\n",
            "\"/api\"",
        ),
    ] {
        let files = [("main.py".to_owned(), source.to_owned()), config.clone()];
        assert_eq!(outcome(&files), served_under, "{source}");
    }
}
