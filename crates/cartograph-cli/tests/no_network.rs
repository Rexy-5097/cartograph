//! `SECURITY.md` says that the command line and the MCP server have no HTTP
//! client among their dependencies (RULE 013, ADR-0021). `Cargo.lock` is what
//! decides that, so it is what this reads (#343).

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The crates that open a connection, or exist to secure one.
const CLIENTS: [&str; 9] = [
    "cartograph-ask",
    "ureq",
    "reqwest",
    "hyper",
    "curl",
    "isahc",
    "attohttpc",
    "rustls",
    "native-tls",
];

/// Every package in the lock file, by name, with the names it depends on. Two
/// versions of one package are taken together, and a workspace crate's list
/// holds what its tests use: both can only make the check stricter.
fn packages() -> HashMap<String, HashSet<String>> {
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let lock = std::fs::read_to_string(lock).expect("the workspace has a lock file");
    let mut packages: HashMap<String, HashSet<String>> = HashMap::new();
    for package in lock.replace('\r', "").split("[[package]]\n").skip(1) {
        let name = package
            .lines()
            .find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
            .expect("a package has a name");
        let needs = package
            .split_once("dependencies = [\n")
            .map_or("", |(_, rest)| {
                rest.split_once(']').expect("the list ends").0
            });
        let needs = needs.lines().map(|line| {
            let line = line.trim().trim_matches([',', '"']);
            // `hashbrown 0.15.5` when there are several versions.
            line.split(' ').next().unwrap_or(line).to_owned()
        });
        packages.entry(name.to_owned()).or_default().extend(needs);
    }
    packages
}

/// The clients `package` depends on, directly or not.
fn clients_of(package: &str) -> Vec<&'static str> {
    let packages = packages();
    let mut reached = HashSet::new();
    let mut pending = vec![package];
    while let Some(name) = pending.pop() {
        if reached.insert(name) {
            let needs = packages.get(name).expect("every dependency is listed");
            pending.extend(needs.iter().map(String::as_str));
        }
    }
    let mut found = CLIENTS.to_vec();
    found.retain(|client| *client != package && reached.contains(client));
    found
}

#[test]
fn the_command_line_and_the_mcp_server_have_no_http_client() {
    for package in ["cartograph-cli", "cartograph-mcp"] {
        let clients = clients_of(package);
        assert!(clients.is_empty(), "{package} depends on {clients:?}");
    }
}

/// The search finds one where there is one, so an empty answer above means
/// something.
#[test]
fn the_desktop_application_has_one() {
    let clients = clients_of("cartograph-desktop");
    for expected in ["cartograph-ask", "ureq", "rustls"] {
        assert!(clients.contains(&expected), "{clients:?}");
    }
}
