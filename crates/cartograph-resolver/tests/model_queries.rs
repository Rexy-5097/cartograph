//! Which models a function's queries reach (#308, #309), as a table: see
//! `model_queries/cases.txt`.

use std::collections::{BTreeMap, BTreeSet};

use cartograph_parser::Analyzer;
use cartograph_resolver::OrmAnalysis;

const CASES: &str = include_str!("model_queries/cases.txt");

/// The text between `@name` and `@end`, for the models cases share.
fn shared(name: &str) -> &'static str {
    let (_, rest) = CASES
        .split_once(&format!("\n@{name}\n"))
        .expect("the shared models are there");
    rest.split_once("@end").expect("they end").0
}

#[test]
fn every_query_reaches_the_models_the_table_says() {
    let mut parser = Analyzer::new().expect("grammars load");
    let mut wrong = Vec::new();
    let mut lines_checked = 0;
    let (_, cases) = CASES.split_once("\n### ").expect("there are cases");
    for case in cases.split("\n### ") {
        let (name, files) = case.split_once('\n').expect("a case has files");
        let sources: Vec<(String, String)> = files
            .split("--- ")
            .skip(1)
            .map(|file| {
                let (path, source) = file.split_once('\n').unwrap_or((file, ""));
                let source = source
                    .replace("@django\n", shared("django"))
                    .replace("@sqlalchemy\n", shared("sqlalchemy"))
                    .replace("@sqlmodel\n", shared("sqlmodel"));
                (path.trim().to_owned(), source)
            })
            .collect();
        let files: Vec<_> = sources
            .iter()
            .map(|(path, source)| {
                parser
                    .analyze_source(path, source)
                    .expect("the path is valid")
            })
            .collect();
        let mut found: BTreeMap<(&str, usize), BTreeSet<&str>> = BTreeMap::new();
        let orm = OrmAnalysis::build(&files);
        for access in &orm.accesses {
            assert!(access.handler.is_some(), "{name}: {access:?}");
            found
                .entry((access.file.as_str(), access.span.start_line as usize))
                .or_default()
                .insert(&access.model);
        }
        for (path, source) in &sources {
            for (number, line) in source.lines().enumerate() {
                let Some((_, expected)) = line.split_once("#= ") else {
                    continue;
                };
                lines_checked += 1;
                let reached = found.remove(&(path.as_str(), number + 1));
                let reached = reached.unwrap_or_default();
                let expected: BTreeSet<&str> =
                    expected.split_whitespace().filter(|m| *m != "-").collect();
                if reached != expected {
                    wrong.push(format!("{name}: {line}\n    found {reached:?}"));
                }
            }
        }
        for ((path, line), models) in found {
            wrong.push(format!(
                "{name}: {path}:{line} says nothing, found {models:?}"
            ));
        }
    }
    assert!(lines_checked > 100, "only {lines_checked} lines were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
