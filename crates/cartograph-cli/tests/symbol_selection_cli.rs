//! The reproductions of #205 and #207, through the real binary.
//!
//! A table named exactly like its model class must be selectable in `trace`
//! and `blast`, and the ambiguity hint must name a qualifier that reaches it
//! (#205). A `file:Symbol` qualifier written with `.\` selects the same file as
//! one written with `./` or `/` (#207).

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

const AMBIGUOUS: i32 = 6;
const NOT_FOUND: i32 = 5;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-symsel-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn run(&self, args: &[&str]) -> Output {
        cartograph()
            .args(args)
            .arg("--path")
            .arg(&self.root)
            .output()
            .expect("the binary runs")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The #205 reproduction: `db_table = "Customer"` on `class Customer`.
fn customer(tag: &str) -> Tree {
    let tree = Tree::new(tag);
    tree.write(
        "app/models.py",
        "from django.db import models\n\n\nclass Customer(models.Model):\n    class Meta:\n        db_table = \"Customer\"\n",
    );
    tree.write(
        "app/views.py",
        "from .models import Customer\n\n\ndef list_customers(request):\n    return Customer.objects.all()\n",
    );
    tree
}

/// The #207 reproduction.
fn order(tag: &str) -> Tree {
    let tree = Tree::new(tag);
    tree.write(
        "api/models.py",
        "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
    );
    tree
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "no JSON on stdout: {e}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn the_bare_name_of_a_table_and_its_class_stays_ambiguous() {
    let tree = customer("bare");
    for command in ["trace", "blast"] {
        let output = tree.run(&[command, "Customer"]);
        assert_eq!(output.status.code(), Some(AMBIGUOUS), "{}", stderr(&output));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn the_ambiguity_hint_names_a_qualifier_that_reaches_the_table() {
    let tree = customer("hint");
    for command in ["trace", "blast"] {
        let text = stderr(&tree.run(&[command, "Customer"]));
        assert!(
            text.contains(&format!("`cartograph {command} table:Customer`")),
            "the hint must give the kind form for the table: {text}"
        );
        assert!(
            text.contains("qualifying the name with its file"),
            "the file form still applies to the class: {text}"
        );
        // The example is for the command the user ran (#205's note).
        let other = if command == "trace" { "blast" } else { "trace" };
        assert!(
            !text.contains(&format!("cartograph {other} ")),
            "{command} must not suggest `{other}`: {text}"
        );
    }
}

#[test]
fn a_kind_qualifier_selects_the_table_in_trace_and_blast() {
    let tree = customer("kind");

    let trace = tree.run(&["trace", "table:Customer", "--json"]);
    assert_eq!(trace.status.code(), Some(0), "{}", stderr(&trace));
    let trace = json(&trace);
    assert_eq!(trace["result"]["from"]["kind"], "table", "{trace:#}");
    assert_eq!(trace["result"]["from"]["name"], "Customer");

    let blast = tree.run(&["blast", "table:Customer", "--json"]);
    assert_eq!(blast.status.code(), Some(0), "{}", stderr(&blast));
    let blast = json(&blast);
    assert_eq!(blast["result"]["target"]["kind"], "table", "{blast:#}");

    // The class reached by its kind and by its file is the same class.
    for query in ["class:Customer", "models.py:Customer"] {
        let output = tree.run(&["blast", query, "--json"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{query}: {}",
            stderr(&output)
        );
        assert_eq!(
            json(&output)["result"]["target"]["kind"],
            "class",
            "{query}"
        );
    }
}

#[test]
fn a_qualifier_that_is_no_kind_and_no_file_is_still_not_found() {
    let tree = customer("nokind");
    for query in ["tables:Customer", "Table:Customer", ":Customer"] {
        let output = tree.run(&["blast", query]);
        assert_eq!(
            output.status.code(),
            Some(NOT_FOUND),
            "{query}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn a_dot_backslash_file_qualifier_selects_the_file() {
    let tree = order("dotbackslash");
    for query in [
        ".\\api\\models.py:Order",
        "./api/models.py:Order",
        "api\\models.py:Order",
        ".\\api/models.py:Order",
    ] {
        for command in ["trace", "blast"] {
            let output = tree.run(&[command, query]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "{command} {query}: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
fn a_kind_written_in_another_case_is_explained() {
    let tree = customer("miscased");
    for command in ["trace", "blast"] {
        let output = tree.run(&[command, "Table:Customer"]);
        assert_eq!(output.status.code(), Some(NOT_FOUND));
        let text = stderr(&output);
        assert!(
            text.contains("Kind tokens are lowercase: `table:Customer`"),
            "{command}: {text}"
        );
    }
    // A qualifier that is no kind in any case says nothing about kinds.
    let text = stderr(&tree.run(&["blast", "tables:Customer"]));
    assert!(!text.contains("Kind tokens"), "{text}");
}

/// Two versions of a service with the same classes, and a property with a
/// setter (#301): following the hint, once or twice, must reach a symbol.
#[test]
fn the_ambiguity_hint_never_leads_back_to_itself() {
    let tree = Tree::new("circle");
    tree.write(
        "models.py",
        "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\nclass User(db.Model):\n    pass\nclass Item(db.Model):\n    pass\n",
    );
    let service = "from models import Item, User\nclass Users:\n    def create(self):\n        User.query.all()\nclass Items:\n    def create(self):\n        Item.query.all()\n";
    tree.write("v1/api.py", service);
    tree.write("v2/api.py", service);
    tree.write(
        "box.py",
        "from models import Item, User\nclass Box:\n    @property\n    def item(self):\n        return Item.query.all()\n    @item.setter\n    def item(self, value):\n        User.query.all()\n",
    );
    for command in ["trace", "blast"] {
        for (query, offered) in [
            ("create", "v1/api.py:Users.create"),
            ("v2/api.py:create", "v2/api.py:Users.create"),
            ("Items.create", "v1/api.py:Items.create"),
            ("item", "Box.item#1"),
            ("box.py:Box.item", "Box.item#1"),
        ] {
            let output = tree.run(&[command, query]);
            assert_eq!(output.status.code(), Some(AMBIGUOUS), "{command} {query}");
            let hint = stderr(&output);
            assert!(
                hint.contains(&format!("`cartograph {command} {offered}`")),
                "{command} {query}: {hint}"
            );
            // The list shows the first of the two as `Box.item`.
            assert_eq!(
                hint.contains("`#1` asks for the first"),
                offered.contains('#')
            );
            let followed = tree.run(&[command, offered]);
            assert_eq!(followed.status.code(), Some(0), "{}", stderr(&followed));
        }
    }
}
