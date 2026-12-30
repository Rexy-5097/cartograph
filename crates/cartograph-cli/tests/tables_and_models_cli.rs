//! What `trace` and `blast` say of a table that more than one model has: a
//! model that shares its parent's (#343).

use std::path::PathBuf;
use std::process::Command;

/// A tree under the system temporary directory, removed when dropped.
struct Tree(PathBuf);

impl Tree {
    fn new(label: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-cli-tables")
            .join(format!("{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, contents) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("fixture directory");
            std::fs::write(path, contents).expect("fixture file");
        }
        Self(root)
    }

    /// Runs the binary inside the tree: what it prints, with every run of
    /// white space as one space, and the exit code.
    fn run(&self, args: &[&str]) -> (String, i32) {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("binary runs");
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8(text).expect("UTF-8");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (text, output.status.code().expect("an exit code"))
    }

    fn text(&self, args: &[&str]) -> String {
        let (text, code) = self.run(args);
        assert_eq!(code, 0, "{args:?}: {text}");
        text
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ── a model that shares its parent's table (#343) ───────────────────────

#[test]
fn a_query_on_a_subclass_reaches_the_table_of_its_parent() {
    let tree = Tree::new(
        "shared",
        &[(
            "staff.py",
            "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase): pass\n\n\
             class Employee(Base):\n    __tablename__ = \"employees\"\n\n\
             class Manager(Employee):\n    \
             __mapper_args__ = {\"polymorphic_identity\": \"manager\"}\n\n\
             def managers(session):\n    return session.query(Manager).all()\n",
        )],
    );
    let trace = tree.text(&["trace", "managers"]);
    assert!(
        trace.contains(
            "Manager maps to table \"employees\"; shares \"employees\" with `Employee` \
             (staff.py:5), which it inherits from"
        ),
        "{trace}"
    );
    let blast = tree.text(&["blast", "table:employees"]);
    for dependent in ["Class Employee", "Class Manager", "Function managers"] {
        assert!(blast.contains(dependent), "{dependent}: {blast}");
    }
}

/// Where the primary key that decides it is not read, the trace says so.
#[test]
fn a_flask_subclass_whose_primary_key_is_not_read_ends_the_trace_with_the_reason() {
    let tree = Tree::new(
        "unread-key",
        &[(
            "staff.py",
            "from flask_sqlalchemy import SQLAlchemy\nfrom corp import key\n\n\
             db = SQLAlchemy()\n\nclass Employee(db.Model):\n    \
             id = db.Column(db.Integer, primary_key=True)\n\n\
             class Manager(Employee):\n    id = key()\n\n\
             def managers():\n    return Manager.query.all()\n",
        )],
    );
    let trace = tree.text(&["trace", "managers"]);
    assert!(
        trace.contains(
            "no __tablename__ declared; it inherits from the model `Employee`, and has a table of \
             its own only with a primary key of its own, which is not known: `id` in `Manager` is \
             not read"
        ),
        "{trace}"
    );
}
