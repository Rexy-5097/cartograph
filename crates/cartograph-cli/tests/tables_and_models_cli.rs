//! What `trace` and `blast` say of a table that more than one model has: a
//! model that shares its parent's (#343), and models that each name it (#327).
//! And what a project written with `SQLModel` reaches (#321).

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

// ── a table that several models name (#327) ─────────────────────────────

const BASE: &str =
    "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase): pass\n\n";

/// A model of its own `Base`.
fn model(class: &str, table: &str) -> String {
    format!("{BASE}class {class}(Base):\n    __tablename__ = \"{table}\"\n")
}

/// A function that queries `class` of `module`.
fn job(module: &str, class: &str, name: &str) -> String {
    format!(
        "from {module} import {class}\n\ndef {name}(session):\n    \
         return session.query({class}).all()\n"
    )
}

/// The issue: two services, each with a `users` table.
#[test]
fn blast_says_that_a_table_is_named_by_more_than_one_model() {
    let tree = Tree::new(
        "two-services",
        &[
            ("shop/models.py", &model("ShopUser", "users")),
            ("crm/models.py", &model("CrmUser", "users")),
            ("shop/jobs.py", &job("shop.models", "ShopUser", "shop_job")),
            ("crm/jobs.py", &job("crm.models", "CrmUser", "crm_job")),
        ],
    );
    let blast = tree.text(&["blast", "table:users"]);
    assert!(
        blast.contains(
            "4 artefacts depend on it, up to 2 hops away `users` is named by 2 models: CrmUser \
             (crm/models.py:5), ShopUser (shop/models.py:5). Whether they share one Base, one \
             database and one schema is not read. If they do not, these are different tables, \
             and some of what is listed depends on another `users`. To ask about one of them, \
             name its model: `cartograph blast CrmUser`."
        ),
        "{blast}"
    );
    // Nothing is left out, and the advice leads to one service alone.
    for dependent in ["CrmUser", "ShopUser", "crm_job", "shop_job"] {
        assert!(blast.contains(dependent), "{dependent}: {blast}");
    }
    let one = tree.text(&["blast", "CrmUser"]);
    assert!(
        one.contains("crm_job") && !one.contains("shop_job"),
        "{one}"
    );
    assert!(!one.contains("is named by"), "{one}");
}

/// Ordinary projects hear nothing: one model, however many use it, and the
/// models of one hierarchy that share its table.
#[test]
fn blast_says_nothing_of_a_table_one_model_names() {
    let family = format!(
        "{}\nclass Admin(User):\n    __mapper_args__ = {{\"polymorphic_identity\": \"a\"}}\n",
        model("User", "users")
    );
    let tree = Tree::new(
        "one-model",
        &[
            ("shared/models.py", &family),
            ("shop/jobs.py", &job("shared.models", "User", "shop_job")),
            ("crm/jobs.py", &job("shared.models", "Admin", "crm_job")),
            ("crm/models.py", &model("Audit", "auth.users")),
        ],
    );
    let blast = tree.text(&["blast", "table:users"]);
    assert!(blast.contains("crm_job"), "{blast}");
    assert!(!blast.contains("is named by"), "{blast}");
    let json = tree.text(&["blast", "table:users", "--json"]);
    assert!(!json.contains("named_by"), "{json}");
    assert!(json.contains("\"schema_version\": \"1.3\""), "{json}");
}

/// Models of two frameworks, named and derived, and a test's stand-in.
#[test]
fn blast_counts_every_model_that_names_the_table_and_no_excluded_test() {
    let django = "from django.db import models\n\nclass Order(models.Model):\n    \
                  class Meta:\n        managed = False\n        db_table = \"orders\"\n";
    let flask = "from flask_sqlalchemy import SQLAlchemy\ndatabase = SQLAlchemy()\n\n\
                 class Orders(database.Model):\n    \
                 id = database.Column(database.Integer, primary_key=True)\n";
    let tree = Tree::new(
        "frameworks",
        &[
            ("web/models.py", django),
            ("worker/models.py", flask),
            ("tests/test_orders.py", &model("FakeOrder", "orders")),
        ],
    );
    let blast = tree.text(&["blast", "table:orders"]);
    assert!(
        blast.contains(
            "named by 3 models: FakeOrder (tests/test_orders.py:5), Order (web/models.py:3), \
             Orders (worker/models.py:4)"
        ),
        "{blast}"
    );
    let blast = tree.text(&["blast", "table:orders", "--exclude-tests"]);
    assert!(blast.contains("named by 2 models: Order"), "{blast}");
}

/// Two classes of one name are both refused, so neither has a link.
#[test]
fn a_table_of_refused_models_is_explained_and_not_called_unknown() {
    let user = model("User", "users");
    let account = model("Account", "users");
    let files = [
        ("shop/models.py", user.as_str()),
        ("crm/models.py", user.as_str()),
        ("auth/models.py", account.as_str()),
    ];
    let tree = Tree::new("refused", &files[..2]);
    for command in ["blast", "trace"] {
        for symbol in ["users", "table:users"] {
            let (said, code) = tree.run(&[command, symbol]);
            assert_eq!(code, 5, "{said}");
            assert!(
                said.contains(
                    "`users` is the table of 2 models, which were each refused because another \
                     model class has the same name: User (crm/models.py:5), User \
                     (shop/models.py:5)"
                ),
                "{command} {symbol}: {said}"
            );
        }
    }
    let (said, code) = tree.run(&["blast", "table:orders"]);
    assert_eq!(code, 5);
    assert!(!said.contains("is the table of"), "{said}");

    let tree = Tree::new("refused-and-one", &files);
    let blast = tree.text(&["blast", "table:users"]);
    assert!(
        blast.contains("named by 3 models: Account (auth/models.py:5), User (crm/models.py:5)"),
        "{blast}"
    );
    assert!(
        blast.contains(
            "User (crm/models.py:5), User (shop/models.py:5) were refused because another model \
             class has the same name, so what uses them is not listed. To ask about one of them, \
             name its model: `cartograph blast Account`."
        ),
        "{blast}"
    );
    // Only what uses Account is listed.
    assert!(
        blast.contains("these are different tables. User (crm/models.py:5)"),
        "{blast}"
    );
}

/// `AdminUser`, which shares the table of the `User` of `package`.
fn admin(package: &str) -> String {
    format!(
        "from {package}.models import User\n\nclass AdminUser(User):\n    \
         __mapper_args__ = {{\"polymorphic_identity\": \"admin\"}}\n"
    )
}

/// The table is in the graph by the subclass, and what uses the parent is not
/// in the list.
#[test]
fn blast_names_the_refused_model_of_a_table_that_only_a_subclass_reaches() {
    let users = model("User", "users");
    let accounts = model("User", "accounts");
    let admin = admin("crm");
    let staff = job("crm.staff", "AdminUser", "staff");
    let list = job("crm.models", "User", "list_users");
    let tree = |label: &str, other: &str| {
        Tree::new(
            label,
            &[
                ("crm/models.py", users.as_str()),
                ("shop/models.py", other),
                ("crm/staff.py", admin.as_str()),
                ("crm/jobs.py", staff.as_str()),
                ("crm/list.py", list.as_str()),
            ],
        )
    };

    let one = tree("one-refused", &accounts);
    let blast = one.text(&["blast", "table:users"]);
    assert!(
        blast.contains(
            "2 artefacts depend on it, up to 2 hops away `users` is named by the model User \
             (crm/models.py:5), which was refused because another model class has the same name, \
             so what uses it is not listed. depth"
        ),
        "{blast}"
    );
    assert!(!blast.contains("list_users"), "{blast}");
    let json = one.text(&["blast", "table:users", "--json"]);
    assert!(json.contains("\"schema_version\": \"1.7\""), "{json}");
    assert!(
        json.contains(
            "\"named_by\": [ { \"model\": \"User\", \"file\": \"crm/models.py\", \"line\": 5, \
             \"refused\": true } ]"
        ),
        "{json}"
    );

    // Both name it. No advice: `blast User` finds nothing.
    let two = tree("two-refused", &users);
    let blast = two.text(&["blast", "table:users"]);
    assert!(
        blast.contains(
            "`users` is named by 2 models: User (crm/models.py:5), User (shop/models.py:5). \
             Whether they share one Base, one database and one schema is not read. If they do \
             not, these are different tables. User (crm/models.py:5), User (shop/models.py:5) \
             were refused because another model class has the same name, so what uses them is \
             not listed. depth"
        ),
        "{blast}"
    );
}

/// A handler is often named after what it lists.
#[test]
fn a_table_of_refused_models_is_explained_beside_a_function_of_its_name() {
    let user = model("User", "users");
    let handler = "def users():\n    return []\n";
    let tree = Tree::new(
        "refused-and-a-function",
        &[
            ("shop/models.py", user.as_str()),
            ("crm/models.py", user.as_str()),
            ("shop/api.py", handler),
        ],
    );
    let table = "`users` is the table of 2 models, which were each refused";
    let function = "`users` is declared in the source (shop/api.py:1), but no relationship in \
                    this analysis touches it";
    for command in ["blast", "trace"] {
        let (said, code) = tree.run(&[command, "users"]);
        assert_eq!(code, 5, "{said}");
        assert!(said.contains(&format!("{function}. {table}")), "{said}");
        let (said, _) = tree.run(&[command, "table:users"]);
        assert!(said.contains(table) && !said.contains(function), "{said}");
        for other in ["function:users", "shop/api.py:users"] {
            let (said, _) = tree.run(&[command, other]);
            assert!(said.contains(function) && !said.contains(table), "{said}");
        }
    }
}

// ── SQLModel (#321) ─────────────────────────────────────────────────────

/// The project of the issue.
#[test]
fn a_request_reaches_the_table_of_a_sqlmodel() {
    let tree = Tree::new(
        "sqlmodel",
        &[
            (
                "main.py",
                "from fastapi import FastAPI\nfrom sqlmodel import Session, select\n\
                 from models import Order\napp = FastAPI()\n\n\
                 @app.get(\"/api/orders\")\ndef list_orders(session: Session):\n    \
                 return session.exec(select(Order)).all()\n",
            ),
            (
                "models.py",
                "from sqlmodel import Field, SQLModel\n\n\
                 class OrderRead(SQLModel):\n    id: int\n\n\
                 class Order(SQLModel, table=True):\n    \
                 id: int | None = Field(default=None, primary_key=True)\n",
            ),
            (
                "web/api.ts",
                "export const listOrders = () => fetch(\"/api/orders\");\n",
            ),
        ],
    );
    let summary = tree.text(&["."]);
    for line in [
        "ORM models 1 classes recognised",
        "database tables 1 models that resolved",
    ] {
        assert!(summary.contains(line), "{line}: {summary}");
    }
    assert!(!summary.contains("possible models"), "{summary}");
    let trace = tree.text(&["trace", "listOrders"]);
    assert!(
        trace.contains(
            "Order maps to table \"order\"; derived \"order\" by SQLModel's default, the class name in lower case"
        ),
        "{trace}"
    );
}

/// What is not known to be a table is counted, and `match` says why.
#[test]
fn a_sqlmodel_whose_table_is_not_a_literal_is_said_to_be_refused() {
    let tree = Tree::new(
        "sqlmodel-refused",
        &[(
            "models.py",
            "from sqlmodel import SQLModel\nfrom flags import IS_TABLE\n\n\
             class Order(SQLModel, table=IS_TABLE):\n    id: int\n",
        )],
    );
    let summary = tree.text(&["."]);
    for line in [
        "ORM models 0 classes",
        "possible models 1 may be models, but not shown to be: no table or edge",
        "cartograph match . why the refusal happened",
    ] {
        assert!(summary.contains(line), "{line}: {summary}");
    }
    let text = tree.text(&["match", "."]);
    assert!(
        text.contains(
            "1 possible model(s), not shown to be one — no table, no edge Order: models.py:4 \
             table not resolved: `table` is given `IS_TABLE`, which is not a literal"
        ),
        "{text}"
    );
}
