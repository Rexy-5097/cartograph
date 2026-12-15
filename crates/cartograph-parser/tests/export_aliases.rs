//! `export { a as b }` clauses (#193).
//!
//! The exported name is `b`. The local `a` is not exported under its own name
//! unless another clause or its declaration exports it, and `a as default` is
//! a default export, as `export default a` is.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{ExportStatus, FileAnalysis, Symbol, SymbolKind};

fn analyze(path: &str, source: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_source(path, source)
        .expect("analyses")
}

fn symbols<'a>(analysis: &'a FileAnalysis, name: &str) -> Vec<&'a Symbol> {
    analysis
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none())
        .collect()
}

fn only<'a>(analysis: &'a FileAnalysis, name: &str) -> &'a Symbol {
    let found = symbols(analysis, name);
    assert_eq!(found.len(), 1, "one `{name}`: {:#?}", analysis.symbols);
    found[0]
}

#[test]
fn an_aliased_constant_is_exported_under_its_alias_only() {
    let analysis = analyze(
        "web/config.ts",
        "const BASE = '/api';\nexport const USERS_BASE = '/api';\nexport { BASE as API_BASE };\n",
    );
    let local = only(&analysis, "BASE");
    assert_eq!(
        local.export,
        ExportStatus::NotExported,
        "the module does not export `BASE` under that name"
    );
    let alias = only(&analysis, "API_BASE");
    assert_eq!(alias.export, ExportStatus::Exported);
    assert_eq!(alias.kind, SymbolKind::Variable);
    // The exported name is bound to the local declaration and its value.
    assert_eq!(alias.span, local.span);
    assert_eq!(alias.value_span, local.value_span);
    assert!(alias.value_span.is_some());
    assert_eq!(
        only(&analysis, "USERS_BASE").export,
        ExportStatus::Exported,
        "an inline export is untouched"
    );
}

#[test]
fn an_aliased_function_is_exported_under_its_alias_and_default() {
    let analysis = analyze(
        "web/api.ts",
        "function loadItems() { return fetch('/api/items'); }\n\
         async function loadUsers() { return fetch('/api/users'); }\n\
         export function loadPlain() { return fetch('/api/plain'); }\n\
         export { loadItems as fetchItems, loadUsers as default };\n",
    );
    assert_eq!(
        only(&analysis, "loadItems").export,
        ExportStatus::NotExported
    );
    let alias = only(&analysis, "fetchItems");
    assert_eq!(alias.export, ExportStatus::Exported);
    assert_eq!(alias.kind, SymbolKind::Function);
    assert_eq!(alias.span, only(&analysis, "loadItems").span);

    // `loadUsers as default` is `export default loadUsers`: the declaration
    // is default-exported and no symbol named `default` is invented.
    let users = only(&analysis, "loadUsers");
    assert_eq!(users.export, ExportStatus::DefaultExported);
    assert!(
        symbols(&analysis, "default").is_empty(),
        "{:#?}",
        analysis.symbols
    );
    assert_eq!(only(&analysis, "loadPlain").export, ExportStatus::Exported);

    // The requests stay inside the functions that issue them.
    let enclosing: Vec<Option<&str>> = analysis
        .http_calls
        .iter()
        .map(|c| c.enclosing.as_deref())
        .collect();
    assert_eq!(
        enclosing,
        vec![Some("loadItems"), Some("loadUsers"), Some("loadPlain")]
    );
}

#[test]
fn a_name_exported_both_plainly_and_under_an_alias_is_exported_under_both() {
    let analysis = analyze(
        "web/config.ts",
        "const BASE = '/api';\nexport { BASE, BASE as API_BASE, BASE as V1 };\n",
    );
    assert_eq!(only(&analysis, "BASE").export, ExportStatus::Exported);
    assert_eq!(only(&analysis, "API_BASE").export, ExportStatus::Exported);
    assert_eq!(only(&analysis, "V1").export, ExportStatus::Exported);
}

#[test]
fn an_alias_spelled_as_its_own_name_adds_nothing() {
    let analysis = analyze(
        "web/config.ts",
        "const BASE = '/api';\nexport { BASE as BASE };\n",
    );
    assert_eq!(only(&analysis, "BASE").export, ExportStatus::Exported);
    assert_eq!(analysis.symbols.len(), 1, "{:#?}", analysis.symbols);
}

#[test]
fn an_alias_of_a_name_the_module_does_not_declare_records_no_symbol() {
    // `x` is imported, not declared here: there is no declaration to bind
    // `y` to, so nothing is claimed about it.
    let analysis = analyze(
        "web/barrel.ts",
        "import { x } from './m';\nexport { x as y };\nexport { missing as gone };\n",
    );
    assert!(analysis.symbols.is_empty(), "{:#?}", analysis.symbols);
}

#[test]
fn an_alias_never_reaches_a_nested_declaration() {
    // Only module-scope declarations are exportable.
    let analysis = analyze(
        "web/nested.ts",
        "export function outer() { function inner() {} return inner; }\nexport { inner as alias };\n",
    );
    assert!(
        symbols(&analysis, "alias").is_empty(),
        "{:#?}",
        analysis.symbols
    );
}

#[test]
fn a_re_export_with_an_alias_stays_a_forwarding_import() {
    // `export { a as b } from './m'` declares nothing here: it is recorded as
    // the import it is, with the alias as the bound name, and no symbol.
    let analysis = analyze(
        "web/index.ts",
        "export { loadItems as fetchItems, loadUsers as default } from './api';\n",
    );
    assert!(analysis.symbols.is_empty(), "{:#?}", analysis.symbols);
    assert_eq!(analysis.imports.len(), 1);
    let named: Vec<(&str, Option<&str>)> = analysis.imports[0]
        .named
        .iter()
        .map(|n| (n.imported.as_str(), n.local.as_deref()))
        .collect();
    assert_eq!(
        named,
        vec![
            ("loadItems", Some("fetchItems")),
            ("loadUsers", Some("default"))
        ]
    );
}
