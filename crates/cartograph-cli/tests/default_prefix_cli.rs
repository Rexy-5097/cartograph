//! A relationship that rests on a default of the code says so in every command
//! (#328, ADR-0026), exercised through the real binary.
//!
//! The JSON documents are checked against their schema in `schema.rs`; this is
//! what a person reads.

use std::path::PathBuf;
use std::process::Command;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-prefix-{tag}-{}-{:?}",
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

    fn path(&self) -> &str {
        self.root.to_str().expect("UTF-8 temp path")
    }

    /// `FastAPI`'s official template in small: a router included with `prefix`,
    /// a setting whose default is `/api/v1`, and a client.
    fn template(tag: &str, prefix: &str) -> Self {
        let tree = Self::new(tag);
        tree.write(
            "app/config.py",
            "from pydantic_settings import BaseSettings\n\n\
             class Settings(BaseSettings):\n    API_V1_STR: str = \"/api/v1\"\n\n\
             settings = Settings()\n",
        );
        tree.write(
            "app/main.py",
            &format!(
                "from fastapi import APIRouter, FastAPI\nfrom app.config import settings\n\
                 from app.models import User\n\napp = FastAPI()\nrouter = APIRouter()\n\n\
                 @router.get(\"/users\")\ndef read_users(session):\n    \
                 return session.query(User).all()\n\n\
                 app.include_router(router, prefix={prefix})\n"
            ),
        );
        tree.write(
            "app/models.py",
            "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase):\n    \
             pass\n\nclass User(Base):\n    __tablename__ = \"users\"\n",
        );
        tree.write(
            "web/api.ts",
            "export const readUsers = () => fetch(\"/api/v1/users\");\n",
        );
        tree
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .args(args)
        .output()
        .expect("the binary runs");
    assert!(output.status.success(), "{args:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

const SHORT: &str = "settings.API_V1_STR = \"/api/v1\" (app/config.py:4)";

#[test]
fn every_text_form_marks_what_rests_on_a_default() {
    let tree = Tree::template("marked", "settings.API_V1_STR");
    let path = tree.path();

    let said = text(&["match", path]);
    assert!(said.contains("MATCH (strong)"), "{said}");
    let line = format!("\n      rests on a default: {SHORT}\n");
    assert!(said.contains(&line), "{said}");
    assert!(
        said.contains("\n  default prefix   1 (true while"),
        "{said}"
    );
    assert!(!said.contains("Unresolved mounts"), "{said}");

    let said = text(&[path]);
    assert!(
        said.contains("  default prefixes            1   "),
        "{said}"
    );

    let said = text(&["trace", "readUsers", "--path", path]);
    assert!(
        said.contains("the prefix \"/api/v1\" is the default of settings.API_V1_STR in app/config.py:4, which the environment may change"),
        "{said}"
    );
    assert!(
        said.contains("\n1 hop rests on a default that a deployment may change"),
        "{said}"
    );

    let said = text(&["blast", "table:users", "--path", path]);
    let row = |name: &str| {
        let row = said
            .lines()
            .find(|line| line.contains(&format!(" {name} ")))
            .unwrap_or_else(|| panic!("{name} in {said}"));
        row.ends_with("  (default)")
    };
    assert!(row("readUsers"), "{said}");
    assert!(!row("read_users"), "{said}");
    assert_eq!(said.matches(SHORT).count(), 1, "once, however many rows");
}

/// The same project with the prefix written out: nothing is said.
#[test]
fn a_literal_prefix_is_never_marked() {
    let tree = Tree::template("literal", "\"/api/v1\"");
    let path = tree.path();
    for args in [
        vec!["match", path],
        vec![path],
        vec!["trace", "readUsers", "--path", path],
        vec!["blast", "table:users", "--path", path],
        vec!["diff", path, path],
    ] {
        let said = text(&args);
        assert!(!said.to_lowercase().contains("default"), "{args:?}: {said}");
    }
}

/// Moving a prefix into a setting is a change of what the relationship rests
/// on, and is shown as one.
#[test]
fn a_diff_says_which_side_rests_on_a_default() {
    let literal = Tree::template("before", "\"/api/v1\"");
    let setting = Tree::template("after", "settings.API_V1_STR");
    let bare = Tree::template("bare", "settings.API_V1_STR");
    bare.write("web/api.ts", "export const readUsers = () => null;\n");

    let said = text(&["diff", literal.path(), setting.path()]);
    assert!(said.contains("0 added, 0 removed, 1 changed"), "{said}");
    let marked: Vec<&str> = said
        .lines()
        .filter(|line| line.ends_with(" (default prefix)"))
        .collect();
    assert_eq!(marked.len(), 1, "{said}");
    assert!(marked[0].trim_start().starts_with("after"), "{said}");

    let said = text(&["diff", bare.path(), setting.path()]);
    assert!(said.contains("1 added"), "{said}");
    assert!(said.contains("web/api.ts:1 (default prefix)"), "{said}");

    let said = text(&["diff", literal.path(), setting.path(), "--markdown"]);
    assert!(said.contains("| confidence | 0.78 route-matcher"), "{said}");
    assert!(
        said.contains("| 0.39 (default prefix) route-matcher"),
        "{said}"
    );
    let said = text(&["diff", bare.path(), setting.path(), "--markdown"]);
    assert!(said.contains("| 0.39 (default prefix) |"), "{said}");
}

// ── A request without a match, and a prefix that is not known ───────────

/// Routers whose prefixes have no default, each with one route at `path`.
fn behind_unknown_prefixes(tag: &str, count: usize, path: &str) -> Tree {
    use std::fmt::Write as _;

    let tree = Tree::new(tag);
    let mut settings =
        "from pydantic_settings import BaseSettings\n\nclass Settings(BaseSettings):\n".to_owned();
    let mut server =
        "from fastapi import APIRouter, FastAPI\nfrom config import settings\n\napp = FastAPI()\n"
            .to_owned();
    for number in 0..count {
        let _ = writeln!(settings, "    P{number}: str");
        let _ = write!(
            server,
            "r{number} = APIRouter()\n\n@r{number}.get(\"{path}\")\ndef h{number}():\n    \
             return []\n\napp.include_router(r{number}, prefix=settings.P{number})\n"
        );
    }
    settings.push_str("\nsettings = Settings()\n");
    tree.write("config.py", &settings);
    tree.write("main.py", &server);
    tree
}

/// The routes named under `no matching route`, and whether more are counted.
fn named(tree: &Tree, client: &str) -> (Vec<String>, Option<String>) {
    tree.write("web.ts", client);
    let said = text(&["match", tree.path()]);
    assert!(said.contains("no matching route"), "{said}");
    let mut lines = said.lines().map(str::trim_start);
    let routes = lines
        .clone()
        .filter(|line| line.starts_with("may be "))
        .map(str::to_owned)
        .collect();
    let more = lines.find(|line| line.starts_with("and ") && line.ends_with(" more"));
    (routes, more.map(str::to_owned))
}

#[test]
fn a_request_without_a_match_names_the_routes_whose_prefix_is_not_known() {
    let one = behind_unknown_prefixes("one", 1, "/things");
    let (routes, more) = named(&one, "export const a = () => fetch('/beta/things');\n");
    assert_eq!(
        routes,
        [
            "may be main.py:7  GET /things  → h0  (`r0` is included with a prefix that is not \
          known: settings.P0 has no default)"
        ]
    );
    assert_eq!(more, None);

    for (count, shown, counted) in [(3, 3, None), (5, 3, Some("and 2 more"))] {
        let tree = behind_unknown_prefixes(&format!("many-{count}"), count, "/things");
        let (routes, more) = named(&tree, "export const a = () => fetch('/beta/things');\n");
        assert_eq!(routes.len(), shown, "{count}: {routes:?}");
        assert_eq!(more.as_deref(), counted, "{count}");
    }
}

/// A route is named only when the end of the request is its own path.
#[test]
fn a_request_that_cannot_be_to_the_route_names_none() {
    let tree = behind_unknown_prefixes("other", 1, "/things/new");
    for request in [
        "fetch('/beta/other')",
        "fetch('/beta/things/new/x')",
        "fetch('/new')",
        "fetch('/beta/things/new', { method: 'POST' })",
    ] {
        let (routes, _) = named(&tree, &format!("export const a = () => {request};\n"));
        assert!(routes.is_empty(), "{request}: {routes:?}");
    }
    // Every prefix is known: there is nothing to say.
    let tree = Tree::template("known", "settings.API_V1_STR");
    let (routes, _) = named(&tree, "export const a = () => fetch('/v2/users');\n");
    assert!(routes.is_empty(), "{routes:?}");
}
