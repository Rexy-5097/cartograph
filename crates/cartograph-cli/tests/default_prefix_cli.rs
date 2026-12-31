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

    // The later tree may give the setting another value: no longer proved.
    let changed = Tree::template("after-changed", "settings.API_V1_STR");
    changed.write(
        "app/start.py",
        "from app.config import settings\n\nsettings.API_V1_STR = read()\n",
    );
    let said = text(&["diff", setting.path(), changed.path(), "--markdown"]);
    let (_, unproved) = said.split_once("### No longer proved (1)").expect(&said);
    assert!(
        unproved.contains("| `web/api.ts:1` (default prefix) |"),
        "{said}"
    );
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

/// What `match` names for `request`, in a project with this server.
fn named_in(tag: &str, server: &str, request: &str) -> Vec<String> {
    let tree = Tree::new(tag);
    tree.write(
        "config.py",
        "from pydantic_settings import BaseSettings\n\nclass Settings(BaseSettings):\n    \
         API: str\n    KNOWN: str = '/known'\n\nsettings = Settings()\n",
    );
    tree.write("main.py", server);
    let (routes, _) = named(
        &tree,
        &format!("export const a = () => fetch('{request}');\n"),
    );
    let route = |line: String| {
        let route = line.split_once("  ").map(|(_, route)| route.to_owned());
        let route = route.unwrap_or(line);
        route
            .split_once("  (")
            .map(|(route, _)| route.to_owned())
            .unwrap_or(route)
    };
    routes.into_iter().map(route).collect()
}

/// What is known of the prefix behind the part that is not is in the path a
/// request must end with: here four routers have a route of one name, and one
/// of them can serve the request.
#[test]
fn the_known_end_of_a_prefix_decides_which_routes_are_named() {
    use std::fmt::Write as _;

    let head = "from fastapi import APIRouter, FastAPI\nfrom config import settings\n\
                app = FastAPI()\n";
    let mut server = head.to_owned();
    for name in ["billing", "orders", "reports", "users"] {
        let _ = write!(
            server,
            "{name} = APIRouter(prefix='/{name}')\n@{name}.get('/stats')\n\
             def {name}_stats(): ...\n@{name}.get('/{{item_id}}')\ndef {name}_one(): ...\n\
             app.include_router({name}, prefix=settings.API)\n"
        );
    }
    let named = |request: &str| named_in("own", &server, request);
    assert_eq!(
        named("/api/users/stats"),
        [
            "GET /users/stats  → users_stats",
            "GET /users/{item_id}  → users_one"
        ]
    );
    assert_eq!(named("/api/users/5"), ["GET /users/{item_id}  → users_one"]);
    assert!(named("/api/other/stats").is_empty());

    // The prefixes of the inclusions within the one that is not known.
    let nested = format!(
        "{head}api = APIRouter()\nusers = APIRouter()\n@users.get('/stats')\n\
         def users_stats(): ...\napi.include_router(users, prefix='/users')\n\
         app.include_router(api, prefix=settings.API)\n"
    );
    let named = |request: &str| named_in("nested", &nested, request);
    assert_eq!(
        named("/api/users/stats"),
        ["GET /users/stats  → users_stats"]
    );
    assert!(named("/api/other/stats").is_empty());

    // A part that is only a default says nothing of what stands before it.
    let rests = nested.replace("prefix='/users'", "prefix=settings.KNOWN");
    let named = |request: &str| named_in("rests", &rests, request);
    assert_eq!(named("/api/other/stats"), ["GET /stats  → users_stats"]);

    // Whoever includes it, its own prefix stands before its routes.
    let unseen = format!(
        "{head}users = APIRouter(prefix='/users')\n@users.get('/stats')\n\
         def users_stats(): ...\nmake_app().include_router(users)\n"
    );
    let named = |request: &str| named_in("unseen", &unseen, request);
    assert_eq!(
        named("/api/users/stats"),
        ["GET /users/stats  → users_stats"]
    );
    assert!(named("/api/other/stats").is_empty());
}

/// The registration of a blueprint, and the path a namespace is added with,
/// take the place of its own prefix.
#[test]
fn the_known_end_of_a_prefix_follows_the_rules_of_the_framework() {
    let head = "from flask import Blueprint, Flask\nfrom flask_restx import Api, Namespace\n\
                from config import settings\napp = Flask(__name__)\n";
    let blueprint = |mounts: &str| {
        format!(
            "{head}outer = Blueprint('o', __name__)\n\
             users = Blueprint('u', __name__, url_prefix='/users')\n\
             @users.get('/stats')\ndef users_stats(): ...\n{mounts}\n"
        )
    };
    let namespace = |mounts: &str| {
        format!(
            "{head}users = Namespace('users')\n@users.route('/stats')\n\
             class Stats(Resource):\n    def get(self): ...\n{mounts}\n"
        )
    };
    let within = "app.register_blueprint(outer, url_prefix=settings.API)\n";
    let api = "api = Api(app, prefix=settings.API)\n";
    for (tag, server, request, expected) in [
        (
            "replaced",
            blueprint("app.register_blueprint(users, url_prefix=settings.API)"),
            "/api/other/stats",
            Some("GET /stats"),
        ),
        (
            "within",
            blueprint(&format!("{within}outer.register_blueprint(users)")),
            "/api/users/stats",
            Some("GET /users/stats"),
        ),
        (
            "within-other",
            blueprint(&format!("{within}outer.register_blueprint(users)")),
            "/api/other/stats",
            None,
        ),
        (
            "within-restated",
            blueprint(&format!(
                "{within}outer.register_blueprint(users, url_prefix='people')"
            )),
            "/api/people/stats",
            Some("GET /people/stats"),
        ),
        (
            "namespace",
            namespace(&format!("{api}api.add_namespace(users)")),
            "/api/users/stats",
            Some("/users/stats"),
        ),
        (
            "namespace-other",
            namespace(&format!("{api}api.add_namespace(users)")),
            "/api/other/stats",
            None,
        ),
        (
            "namespace-path",
            namespace(&format!("{api}api.add_namespace(users, path='/people')")),
            "/api/people/stats",
            Some("/people/stats"),
        ),
        (
            "namespace-unread-path",
            namespace("api = Api(app)\napi.add_namespace(users, path=settings.API)"),
            "/api/other/stats",
            Some("/stats"),
        ),
    ] {
        let found = named_in(tag, &server, request);
        match expected {
            None => assert!(found.is_empty(), "{tag}: {found:?}"),
            Some(route) => {
                assert_eq!(found.len(), 1, "{tag}: {found:?}");
                assert!(
                    found[0].contains(&format!("{route}  →")),
                    "{tag}: {found:?}"
                );
            }
        }
    }
}

/// A setting that the code changes gives no link, and the line that changes it
/// is said.
#[test]
fn a_refusal_names_what_may_change_the_setting() {
    let tree = Tree::template("changed", "settings.API_V1_STR");
    tree.write(
        "app/start.py",
        "from app.config import settings\n\nsettings.API_V1_STR = read()\n",
    );
    let said = text(&["match", tree.path()]);
    assert!(said.contains("UNSUPPORTED — RoutePrefixUnknown"), "{said}");
    let why = "\n        `router` is included with a prefix that is not known: API_V1_STR is set \
               in app/start.py:3\n";
    assert!(said.contains(why), "{said}");
}
