//! What a request reaches when its URL is not written in the call, through the
//! real binary (#343).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const CASES: &str = include_str!("url_values/cases.txt");
const SERVER: &str = r#"from fastapi import FastAPI
app = FastAPI()

@app.get("/api/orders")
def orders(): ...

@app.post("/api/orders")
def create(): ...

@app.get("/api/orders/{order_id}")
def order(order_id: int): ...

@app.delete("/api/orders/{order_id}")
def remove(order_id: int): ...

@app.get("/api/orders/{order_id}/items")
def items(order_id: int): ...

@app.get("/api/customers")
def customers(): ...

@app.post("/api/widgets")
def widget(): ...

@app.get("/admin/orders")
def admin(): ...

@app.get("/public/orders")
def public(): ...

@app.get("/generic/{thing}")
def generic(thing: str): ...
"#;

/// A throwaway tree, removed when the test finishes.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str, files: &[(String, String)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-url-values-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create");
        std::fs::write(root.join("main.py"), SERVER).expect("write");
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("create");
            std::fs::write(path, text).expect("write");
        }
        Self(root)
    }

    fn run(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(arguments)
            .arg(&self.0)
            .output()
            .expect("the binary runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn matches(&self) -> Vec<Value> {
        let mut report: Value =
            serde_json::from_str(&self.run(&["match", "--json"])).expect("match emits JSON");
        match report["matches"].take() {
            Value::Array(matches) => matches,
            other => panic!("no matches: {other}"),
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The projects of `cases.txt`: a name, and each file with its text.
fn cases() -> Vec<(String, Vec<(String, String)>)> {
    let mut cases: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in CASES.lines() {
        if let Some(name) = line.strip_prefix("### ") {
            cases.push((name.to_owned(), Vec::new()));
        } else if let (Some(path), Some((_, files))) = (line.strip_prefix("--- "), cases.last_mut())
        {
            files.push((path.to_owned(), String::new()));
        } else if let Some((_, text)) = cases.last_mut().and_then(|(_, files)| files.last_mut()) {
            text.push_str(line);
            text.push('\n');
        }
    }
    cases
}

/// The handler a request is joined to, or what is said of it instead.
fn outcome(found: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    match found["status"].as_str() {
        Some("exact" | "strong") => text(&found["candidates"][0]["handler"]),
        Some("unsupported") => text(&found["unsupported_reason"]),
        _ => text(&found["status"]),
    }
}

/// Every marked request reaches the handler it says, or none for the reason it
/// says.
#[test]
fn a_request_reaches_what_its_url_is_made_of() {
    let cases = cases();
    assert!(cases.len() > 10, "the cases were read");
    let mut wrong = String::new();
    for (index, (name, files)) in cases.iter().enumerate() {
        let matches = Tree::new(&index.to_string(), files).matches();
        for (file, text) in files {
            for (number, line) in (1..).zip(text.lines()) {
                let Some((_, expected)) = line.split_once("//= ") else {
                    continue;
                };
                let found = matches
                    .iter()
                    .find(|m| m["client_file"] == *file && m["client_line"] == number)
                    .map_or_else(|| "no request".to_owned(), outcome);
                if found != expected.trim() {
                    let _ = writeln!(wrong, "{name}: {file}:{number} {line}\n    found {found}");
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// A long chain, and a constant that many requests read, end quickly. The
/// chain is past what is read of one URL, so it is refused as it was.
#[test]
fn a_long_chain_and_a_constant_read_often_end() {
    let operands = vec!["f(x)"; 5_000].join(" + ");
    let requests = "  fetch(url);\n".repeat(2_000);
    let files = [(
        "a.ts".to_owned(),
        format!(
            "export const long = (x: any) => fetch(\"/api/customers?\" + {operands});\n\
             export function often() {{\n  const url = \"/api/customers\";\n{requests}}}\n"
        ),
    )];
    let matches = Tree::new("long", &files).matches();
    assert_eq!(matches.len(), 2_001);
    assert_eq!(outcome(&matches[0]), "ClientPathNotCanonical");
    assert!(matches[1..].iter().all(|m| outcome(m) == "customers"));
}

/// An object of translations has nothing to do with a request, and an object
/// of addresses is read as often as it is used.
#[test]
fn a_large_object_and_one_read_often_end() {
    use std::fmt::Write as _;

    let mut words = String::from("export const de = {\n");
    for key in 0..20_000 {
        let _ = writeln!(words, "  k{key}: \"Wert / {key}\",");
    }
    words.push_str("};\nexport const word = () => fetch(de.k7);\n");
    let requests = "export const list = () => fetch(URLS.customers);\n".repeat(1_000);
    let files = [
        (
            "a.ts".to_owned(),
            format!("import {{ URLS }} from \"./urls\";\n{requests}"),
        ),
        (
            "urls.ts".to_owned(),
            "export const URLS = { customers: \"/api/customers\" };\n".to_owned(),
        ),
        ("words.ts".to_owned(), words),
    ];
    let matches = Tree::new("objects", &files).matches();
    assert_eq!(matches.len(), 1_001);
    let linked = matches.iter().filter(|m| outcome(m) == "customers").count();
    assert_eq!(linked, 1_000);
}

/// Helpers that each use the one before twice would give a text that doubles
/// with every one of them.
#[test]
fn helpers_that_grow_with_each_other_end() {
    use std::fmt::Write as _;

    let mut source = String::from("const u0 = (x: string) => `${x}${x}`;\n");
    for at in 1..40 {
        let before = at - 1;
        let _ = writeln!(
            source,
            "const u{at} = (x: string) => `${{u{before}(x)}}${{u{before}(x)}}`;"
        );
    }
    source.push_str("export const grown = () => fetch(u39(\"/api\"));\n");
    source.push_str("export const local = (id: string) => {\n");
    source.push_str("  function url(x: string) { return `/api/orders/${x}/items`; }\n");
    source.push_str(&"  fetch(url(id));\n".repeat(2_000));
    source.push_str("};\n");
    let matches = Tree::new("helpers", &[("a.ts".to_owned(), source)]).matches();
    assert_eq!(matches.len(), 2_001);
    assert_eq!(outcome(&matches[0]), "ClientPathNotCanonical");
    assert!(matches[1..].iter().all(|m| outcome(m) == "items"));
}
