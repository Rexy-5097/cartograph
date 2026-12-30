//! The table of a Flask-SQLAlchemy model without `__tablename__` (#329), as a
//! table: see `flask_tables/cases.txt`.

use cartograph_parser::Analyzer;
use cartograph_resolver::{OrmAnalysis, TableName};

const CASES: &str = include_str!("flask_tables/cases.txt");

#[test]
fn every_model_has_the_table_the_cases_say() {
    let mut parser = Analyzer::new().expect("grammars load");
    let mut wrong = Vec::new();
    let mut classes = 0;
    let (_, cases) = CASES.split_once("\n### ").expect("there are cases");
    for case in cases.split("\n### ") {
        let (name, files) = case.split_once('\n').expect("a case has files");
        // The text before the first file is `models.py`.
        let sources: Vec<(&str, &str)> = files
            .split("--- ")
            .enumerate()
            .map(|(place, file)| match place {
                0 => ("models.py", file),
                _ => file.split_once('\n').unwrap_or((file, "")),
            })
            .collect();
        let files: Vec<_> = sources
            .iter()
            .map(|(path, source)| parser.analyze_source(path, source).expect("a valid path"))
            .collect();
        let orm = OrmAnalysis::build(&files);
        for line in sources.iter().flat_map(|(_, source)| source.lines()) {
            let Some((declared, expected)) = line.split_once("#= ") else {
                continue;
            };
            classes += 1;
            let class = declared.trim().trim_start_matches("class ");
            let class = class.split(['(', ':']).next().expect("a name");
            let found = orm.models.get(class).map(|model| &model.table);
            // A table, with what it assumes; or `? ` and a part of the reason.
            let as_expected = match (found, expected.strip_prefix("? ")) {
                (Some(TableName::Derived { name, rule }), None) => {
                    let (rule, assumes) = rule.split_once("; ").unwrap_or((rule, ""));
                    rule == "Flask-SQLAlchemy's default, the class name in snake case"
                        && format!("{name} {assumes}").trim() == expected
                }
                (Some(TableName::Unresolved { reason }), Some(why)) => reason.contains(why),
                (Some(TableName::Declared { name, .. }), None) => {
                    expected == format!("declared {name}")
                }
                _ => false,
            };
            if !as_expected {
                wrong.push(format!("{name}: {line}\n    found {found:?}"));
            }
        }
    }
    assert!(classes > 40, "only {classes} classes were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
