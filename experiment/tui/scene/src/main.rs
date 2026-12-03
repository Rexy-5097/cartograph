//! `cartograph-scene [PATH]`: a repository's map, as JSON on stdout.
//!
//! EXPERIMENTAL, for the cartograph-tui demo. Prints the desktop payload
//! (the scene: every node with the layout's position and cluster, every
//! edge), each node's file and line, and the pipeline's totals. On failure
//! it prints `{"errors": [{"code", "message", "hint"}]}`, the shape
//! `cartograph --json` uses, and exits non-zero.

use std::path::PathBuf;
use std::process::ExitCode;

use cartograph_desktop::evidence::AnalysisId;
use cartograph_desktop::repository::validate;
use cartograph_desktop::session::analyze_report_as;

fn main() -> ExitCode {
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    // Canonicalised first, so the display name is the folder's, not ".".
    let path = path.canonicalize().unwrap_or(path);
    let result = validate(&path).and_then(|repo| analyze_report_as(&repo, AnalysisId::first()));
    match result {
        Ok((payload, report, _session)) => {
            let out = serde_json::json!({
                "payload": payload,
                "nodes": report.nodes,
                "totals": report.totals,
            });
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            let e = serde_json::to_value(&error).unwrap_or_default();
            let out = serde_json::json!({ "errors": [{
                "code": e.get("kind"),
                "message": e.get("message"),
                "hint": e.get("hint"),
            }] });
            println!("{out}");
            ExitCode::from(3)
        }
    }
}
