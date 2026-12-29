//! Django generic views that name their model with `model = Order` (#333), as a
//! table: see `generic_views/cases.txt`.

use cartograph_parser::Analyzer;
use cartograph_resolver::{AccessKind, AccessOwner, OrmAnalysis};

const CASES: &str = include_str!("generic_views/cases.txt");

const MODELS: &str = "from django.db import models
class Order(models.Model): pass
class Customer(models.Model): pass
";

#[test]
fn every_view_reaches_the_model_the_table_says() {
    let mut parser = Analyzer::new().expect("grammars load");
    let mut wrong = Vec::new();
    let mut classes = 0;
    let (_, cases) = CASES.split_once("\n### ").expect("there are cases");
    for case in cases.split("\n### ") {
        let (name, files) = case.split_once('\n').expect("a case has files");
        let mut sources = vec![("models.py".to_owned(), MODELS.to_owned())];
        // The text before the first file is `views.py`.
        for (place, file) in files.split("--- ").enumerate() {
            let (path, source) = match place {
                0 => ("views.py", file),
                _ => file.split_once('\n').unwrap_or((file, "")),
            };
            sources.push((path.trim().to_owned(), source.to_owned()));
        }
        let files: Vec<_> = sources
            .iter()
            .map(|(path, source)| parser.analyze_source(path, source).expect("a valid path"))
            .collect();
        let orm = OrmAnalysis::build(&files);
        for (path, source) in &sources {
            for line in source.lines() {
                let Some((declared, expected)) = line.split_once("#= ") else {
                    continue;
                };
                classes += 1;
                let class = declared.trim().trim_start_matches("class ");
                let class = class.split(['(', ':']).next().expect("a name");
                let found: Vec<String> = orm
                    .accesses
                    .iter()
                    .filter(|site| {
                        site.file == *path
                            && site.handler.as_deref() == Some(class)
                            && site.owner != AccessOwner::Function
                    })
                    .map(|site| {
                        assert_eq!(site.kind, AccessKind::Query);
                        let from = site.inherited_from.as_ref();
                        let from = from.map_or(String::new(), |c| format!(" from {}", c.class));
                        let assumes = site.assumes.as_ref();
                        let assumes = assumes.map_or(String::new(), |a| format!(", {a}"));
                        format!("{}{from}{assumes}", site.call("(...)"))
                    })
                    .collect();
                let found = found.join(" and ");
                let expected = expected.trim().trim_matches('-');
                if found != expected {
                    wrong.push(format!("{name}: {line}\n    found {found:?}"));
                }
            }
        }
    }
    assert!(classes > 40, "only {classes} classes were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
