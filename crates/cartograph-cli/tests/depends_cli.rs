//! `FastAPI`'s dependencies through the real binary (#318): the project of the
//! issue, and one with the shape of the full-stack template.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let id = std::process::id();
        let root = std::env::temp_dir().join(format!("cartograph-depends-{tag}-{id}"));
        let _ = std::fs::remove_dir_all(&root);
        for (path, contents) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
            std::fs::write(path, contents).expect("write");
        }
        Self { root }
    }

    fn text(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(args)
            .arg("--path")
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        String::from_utf8(output.stdout).expect("UTF-8")
    }

    /// The names of what `blast` says depends on `target`.
    fn dependents(&self, target: &str, more: &[&str]) -> Vec<String> {
        let report = self.text(&[&["blast", target, "--json"], more].concat());
        let report: Value = serde_json::from_str(&report).expect("JSON");
        let reached = report["result"]["reached"].as_array().expect("a list");
        let mut names: Vec<String> = reached
            .iter()
            .map(|entry| entry["node"]["name"].as_str().expect("a name").to_owned())
            .collect();
        names.sort_unstable();
        names
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn the_project_of_the_issue_reaches_the_table() {
    let tree = Tree::new(
        "issue",
        &[
            (
                "main.py",
                "from fastapi import Depends, FastAPI\nfrom models import Order\n\
                 app = FastAPI()\n\n\
                 def current_order(session):\n    return session.query(Order).first()\n\n\
                 @app.get(\"/api/order\")\ndef read_order(order=Depends(current_order)):\n    \
                 return order\n",
            ),
            (
                "models.py",
                "from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column\n\n\
                 class Base(DeclarativeBase): pass\n\n\
                 class Order(Base):\n    __tablename__ = \"orders\"\n    \
                 id: Mapped[int] = mapped_column(primary_key=True)\n",
            ),
            (
                "web/api.ts",
                "export const loadOrder = () => fetch(\"/api/order\");\n",
            ),
        ],
    );
    let trace = tree.text(&["trace", "loadOrder"]);
    let evidence = "FastAPI calls current_order for `order` of read_order, declared in the same \
                    file at line 5, which uses a model through the ORM";
    assert!(trace.contains(evidence), "{trace}");
    assert!(trace.contains("orders  (table)"), "{trace}");
    assert!(!trace.contains("chain ends here"), "{trace}");
    assert_eq!(
        tree.dependents("current_order", &[]),
        ["loadOrder", "read_order"]
    );
    assert_eq!(
        tree.dependents("orders", &[]),
        ["Order", "current_order", "loadOrder", "read_order"]
    );
}

#[test]
fn a_login_shows_every_endpoint_that_needs_it() {
    let tree = Tree::new(
        "template",
        &[
            ("app/__init__.py", ""),
            (
                "app/models.py",
                "from sqlalchemy.orm import DeclarativeBase\n\
                 class Base(DeclarativeBase): pass\n\
                 class User(Base):\n    __tablename__ = 'users'\n",
            ),
            (
                "app/deps.py",
                "from typing import Annotated\nfrom fastapi import Depends\n\
                 from sqlalchemy.orm import Session\nfrom app.models import User\n\
                 def get_db(): yield Session()\n\
                 SessionDep = Annotated[Session, Depends(get_db)]\n\
                 def get_current_user(session: SessionDep) -> User: return session.get(User, 1)\n\
                 CurrentUser = Annotated[User, Depends(get_current_user)]\n\
                 def get_superuser(current_user: CurrentUser) -> User: return current_user\n",
            ),
            (
                "app/users.py",
                "from fastapi import APIRouter, Depends\n\
                 from app.deps import CurrentUser, get_superuser\n\
                 router = APIRouter(prefix='/users')\n\
                 @router.get('/', dependencies=[Depends(get_superuser)])\n\
                 def read_users(): ...\n\
                 @router.get('/me')\n\
                 def read_user_me(current_user: CurrentUser): ...\n\
                 @router.get('/health')\n\
                 def health(): ...\n",
            ),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app.users import router\n\
                 app = FastAPI()\napp.include_router(router)\n",
            ),
            (
                "tests/test_deps.py",
                "from fastapi import FastAPI\nfrom app.deps import CurrentUser\n\
                 app = FastAPI()\n@app.get('/t')\ndef only_in_a_test(user: CurrentUser): ...\n",
            ),
        ],
    );
    assert_eq!(
        tree.dependents("get_current_user", &["--exclude-tests"]),
        ["get_superuser", "read_user_me", "read_users"]
    );
    assert_eq!(
        tree.dependents("get_current_user", &[]),
        [
            "get_superuser",
            "only_in_a_test",
            "read_user_me",
            "read_users"
        ]
    );
}
