//! Regression test: the shipped binary survives very deep folders.
//!
//! Discovery called itself once for each folder level, at about 3 KB of stack
//! a level. Windows gives the main thread 1 MiB, so `cartograph` aborted with a
//! stack overflow at about 350 levels. A small commit can hold thousands.
//!
//! Discovery's own test covers the walk on a thread of that size. This one runs
//! the real executable, so it covers every later stage on the same folders too.

use std::path::PathBuf;
use std::process::Command;

/// Folders in one another, with a source file at the bottom, removed when the
/// test finishes.
struct Repository {
    root: PathBuf,
    /// Every folder, from the outermost.
    levels: Vec<PathBuf>,
}

impl Repository {
    /// `depth` levels, or as many as the system lets a path have.
    fn deep(label: &str, depth: usize) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-deep-directories-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create");
        let mut dir = root.clone();
        let mut levels = Vec::new();
        for _ in 0..depth {
            dir.push("d");
            if std::fs::create_dir(&dir).is_err() {
                break;
            }
            levels.push(dir.clone());
        }
        let source = "from fastapi import FastAPI\napp = FastAPI()\n\
                      @app.get('/deep')\ndef deep():\n    return 1\n";
        // The file's own path is longer than its folder's.
        while let Some(bottom) = levels.last() {
            if std::fs::write(bottom.join("main.py"), source).is_ok() {
                break;
            }
            std::fs::remove_dir(bottom).expect("remove");
            levels.pop();
        }
        std::fs::write(
            root.join("page.ts"),
            "export function load() {\n  return fetch('/deep');\n}\n",
        )
        .expect("write");
        Self { root, levels }
    }
}

impl Drop for Repository {
    /// From the bottom up: `remove_dir_all` may recurse.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.root.join("page.ts"));
        if let Some(bottom) = self.levels.last() {
            let _ = std::fs::remove_file(bottom.join("main.py"));
        }
        for dir in self.levels.iter().rev().chain([&self.root]) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Matches a call at the top to a route at the bottom.
fn a_route_at_the_bottom_is_connected(label: &str, depth: usize) {
    let repository = Repository::deep(label, depth);
    let made = repository.levels.len();
    assert!(made >= 350, "only {made} levels could be made");
    if made < depth {
        // The system's limit on a path's length, not the analysis's.
        eprintln!("{depth} levels: the system allows {made}, so those were checked");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .args(["match", "--json"])
        .arg(&repository.root)
        .output()
        .expect("binary runs");
    assert!(
        output.status.success(),
        "exit status {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let totals = &value["totals"];
    assert_eq!(totals["files"], 2, "{totals}");
    assert_eq!(totals["backend_routes"], 1, "{totals}");
    assert_eq!(totals["edges"], 1, "{totals}");
}

#[test]
fn match_completes_on_folders_seven_hundred_deep() {
    a_route_at_the_bottom_is_connected("700", 700);
}

/// Windows reads a path from its start for every folder made, listed or
/// removed, so this takes a minute there.
#[test]
#[ignore = "slow: 4,000 folders in one another; run by CI on Windows"]
fn match_completes_on_folders_four_thousand_deep() {
    a_route_at_the_bottom_is_connected("4000", 4_000);
}
