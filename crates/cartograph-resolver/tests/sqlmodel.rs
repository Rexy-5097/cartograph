//! Which `SQLModel` classes are models, and the table of each (#321), as a table:
//! see `sqlmodel/cases.txt`.

use cartograph_parser::Analyzer;
use cartograph_resolver::{OrmAnalysis, OrmFlavor, OrmModel, TableName};

const CASES: &str = include_str!("sqlmodel/cases.txt");

/// What the analysis says of a class, as the cases write it.
fn said(model: Option<&OrmModel>) -> String {
    let Some(model) = model else {
        return "-".to_owned();
    };
    match &model.table {
        TableName::Derived { name, rule } => {
            let rule = rule.replace("SQLModel's default, the class name in lower case", "");
            let rule = rule.trim_start_matches("; ");
            format!("{name} {rule}").trim().to_owned()
        }
        TableName::Declared { name, .. } => format!("declared {name}"),
        TableName::Unresolved { reason } => format!("? {reason}"),
        TableName::Shared { name, .. } => format!("shares {name}"),
    }
}

#[test]
fn every_class_has_the_table_the_cases_say() {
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
        assert!(orm.ambiguous.is_empty(), "{name}: {:?}", orm.ambiguous);
        let mut stated = 0;
        for (path, source) in &sources {
            for (number, line) in source.lines().enumerate() {
                let Some((declared, expected)) = line.split_once("#= ") else {
                    continue;
                };
                classes += 1;
                let class = declared.trim().trim_start_matches("class ");
                let class = class.split(['(', ':']).next().expect("a name").trim();
                let here = |model: &&OrmModel| {
                    model.name == class
                        && model.file == *path
                        && model.span.start_line as usize == number + 1
                };
                let model = orm.models.values().find(here);
                let candidate = orm.unresolved_candidates.iter().find(here);
                stated += usize::from(model.is_some()) + usize::from(candidate.is_some());
                // `~ ` before what is said of one that is not known to be a model.
                let found = match candidate {
                    Some(candidate) => format!("~{}", &said(Some(candidate))[1..]),
                    None => said(model),
                };
                let is_sqlmodels = model
                    .or(candidate)
                    .is_none_or(|model| model.flavor == OrmFlavor::SqlModel);
                let as_expected = match expected.chars().next() {
                    // A part of the reason is enough.
                    Some(mark @ ('?' | '~')) => {
                        found.starts_with(mark) && found.contains(expected[1..].trim())
                    }
                    _ => found == expected,
                };
                if !(as_expected && is_sqlmodels) {
                    wrong.push(format!("{name}: {line}\n    found {found}"));
                }
            }
        }
        let all = orm.models.len() + orm.unresolved_candidates.len();
        if stated != all {
            let models: Vec<_> = orm.models.keys().collect();
            wrong.push(format!(
                "{name}: a class the case does not state, in {models:?} and {:?}",
                orm.unresolved_candidates
            ));
        }
    }
    assert!(classes > 100, "only {classes} classes were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A project on its way from `SQLAlchemy` to `SQLModel` has a `User` of each.
/// The older one keeps its table and its links, and the other is listed with
/// the reason.
#[test]
fn a_sqlmodel_gives_way_to_the_one_other_model_of_its_name() {
    let legacy = "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
                  class User(Base):\n    __tablename__ = \"users\"\n";
    let new = "from sqlmodel import SQLModel\nclass User(SQLModel, table=True):\n    id: int\n";
    let django = "from django.db import models\nclass User(models.Model): pass\n";
    let routes = "from app.legacy import User\ndef listed(db):\n    return db.query(User).all()\n";
    let build = |files: &[(&str, &str)]| {
        let mut parser = Analyzer::new().expect("grammars load");
        let read = |(path, source): &(&str, &str)| parser.analyze_source(path, source);
        let files: Result<Vec<_>, _> = files.iter().map(read).collect();
        OrmAnalysis::build(&files.expect("valid paths"))
    };
    let places = |models: &[OrmModel]| -> Vec<String> {
        models.iter().map(|model| model.file.clone()).collect()
    };

    let orm = build(&[
        ("app/legacy.py", legacy),
        ("app/new.py", new),
        ("app/newer.py", new),
        ("app/routes.py", routes),
    ]);
    assert_eq!(orm.models["User"].table.name(), Some("users"));
    assert_eq!(orm.accesses.len(), 1, "{:?}", orm.accesses);
    assert!(orm.ambiguous.is_empty() && orm.rivals.is_empty());
    assert_eq!(
        places(&orm.unresolved_candidates),
        ["app/new.py", "app/newer.py"]
    );
    for refused in &orm.unresolved_candidates {
        let said = refused.table.explain();
        assert!(
            said.contains("another model is called `User`, at app/legacy.py:3"),
            "{said}"
        );
    }

    // Two that main refuses already, or two SQLModels: none is the one to keep.
    for files in [
        &[("a.py", legacy), ("b.py", django), ("c.py", new)][..],
        &[("a.py", new), ("b.py", new)],
    ] {
        let orm = build(files);
        assert_eq!(orm.ambiguous, ["User"]);
        assert!(orm.models.is_empty() && orm.unresolved_candidates.is_empty());
        assert_eq!(places(&orm.rivals).len(), files.len());
    }
}
