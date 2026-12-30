//! What decides between routes that all fit a request, beside their paths.
//!
//! [`crate::matching`] compares paths and methods. What is here is known from
//! the project as a whole and not from the declaration of one route, so the
//! pipeline works it out and hands it on in [`Dispatch`].

use std::collections::HashSet;

use cartograph_parser::model::{FileAnalysis, IncludedUrlConf};

use crate::imports::{ModuleIndex, PythonModule, is_python};
use crate::routers::is_test_path;

/// What is known of how the framework reaches a route.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dispatch {
    /// Whether only tests declare it: see [`test_only_files`].
    pub in_tests: bool,
}

/// Whether a file is named as one of the tests. The names
/// [`is_test_path`] knows, and the two more that Python projects use.
pub(crate) fn is_named_as_a_test(path: &str) -> bool {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    is_test_path(path) || file == "conftest.py" || file.ends_with("_tests.py")
}

/// The Python files that are named as tests, declare routes, and are led to by
/// no import or `include` of the application (#343).
///
/// The folder `tests` of a project about examinations is a part of it, and its
/// `main.py` or `urls.py` says so. Where an import may mean several files, each
/// is taken for one the application uses.
#[must_use]
pub fn test_only_files<'a>(
    files: &'a [FileAnalysis],
    modules: &ModuleIndex<'a>,
) -> HashSet<&'a str> {
    let python = files.iter().filter(|file| is_python(file));
    let (tests, mut leading): (Vec<_>, Vec<_>) =
        python.partition(|file| is_named_as_a_test(&file.path));
    let declares_routes = |file: &&&FileAnalysis| !file.routes.is_empty();
    if !tests.iter().any(|file| declares_routes(&file)) {
        return HashSet::new();
    }
    let mut unused: HashSet<&str> = tests.iter().map(|file| file.path.as_str()).collect();
    while let Some(file) = leading.pop() {
        for path in files_led_to(file, modules) {
            if unused.remove(path.as_str()) {
                leading.extend(modules.file(&path));
            }
        }
    }
    tests
        .iter()
        .filter(declares_routes)
        .map(|file| file.path.as_str())
        .filter(|path| unused.contains(path))
        .collect()
}

/// The files the imports and the `include("…")`s of `file` may name.
fn files_led_to(file: &FileAnalysis, modules: &ModuleIndex<'_>) -> Vec<String> {
    let mut specifiers = Vec::new();
    for import in &file.imports {
        specifiers.push(import.specifier.clone());
        // `from exam import tests`: the name may be a module.
        for named in &import.named {
            let dot = if import.specifier.ends_with('.') {
                ""
            } else {
                "."
            };
            specifiers.push(format!("{}{dot}{}", import.specifier, named.imported));
        }
    }
    specifiers.extend(file.url_inclusions.iter().filter_map(|i| match &i.target {
        IncludedUrlConf::Module { specifier } => Some(specifier.clone()),
        _ => None,
    }));
    let mut paths = Vec::new();
    for specifier in specifiers {
        match modules.python_module(&specifier, &file.path) {
            PythonModule::File(path) => paths.push(path),
            PythonModule::Ambiguous(all) => paths.extend(all),
            PythonModule::Outside => {}
        }
    }
    paths
}
