//! What decides between routes that all fit a request, beside their paths.
//!
//! [`crate::matching`] compares paths and methods. What is here is known from
//! the project as a whole and not from the declaration of one route, so the
//! pipeline works it out and hands it on in [`Dispatch`].

use std::collections::HashSet;

use cartograph_core::PrefixDefault;
use cartograph_parser::model::{
    FileAnalysis, HttpMethodHint, IncludedUrlConf, RouteObservation, Span, TemplatePart,
    UrlObservation,
};

use crate::canonical::CanonicalPath;
use crate::imports::{ModuleIndex, PythonModule, is_python};
use crate::routers::is_test_path;
use crate::urlconf::contains;

/// What is known of how the framework reaches a route.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dispatch {
    /// Whether only tests declare it: see [`test_only_files`].
    pub in_tests: bool,
    /// Where it stands among the routes of its application, when that is known.
    pub place: Option<Place>,
    /// What is known of its path, when that was not read.
    pub unread: Option<Unread>,
    /// The methods it serves, when the framework says so and the route does not.
    pub allowed: Option<Allowed>,
    /// Whether it names an endpoint and no view: Flask's
    /// `add_url_rule("/", endpoint="index")`.
    pub names_no_view: bool,
    /// Whether it, or what mounts it, is in an `if`, and so may not be there.
    pub is_conditional: bool,
    /// The defaults that the prefix it is served under rests on (#328). Empty
    /// when the code proves the prefix.
    pub prefix_defaults: Vec<PrefixDefault>,
    /// What is known of the prefix it is served under, when that is not all.
    pub prefix_unread: Option<UnreadPrefix>,
}

/// A route behind a prefix that is not known (#328).
#[derive(Debug, Clone, PartialEq)]
pub struct UnreadPrefix {
    /// Why it is not known.
    pub reason: String,
    /// The route's path with what is known of the end of the prefix: a request
    /// to the route ends with it.
    pub path: CanonicalPath,
}

/// The methods a route serves that does not state them (#343). They only rule
/// requests out: the route still counts as one that declares none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    /// The methods.
    pub methods: Vec<HttpMethodHint>,
    /// Whether a request with another method goes on to the next route that
    /// fits, as in Flask and Starlette. Django answers it with an error.
    pub passes_on: bool,
}

impl Allowed {
    /// What Flask and `FastAPI` serve on a route that is given no methods.
    #[must_use]
    pub fn by_default() -> Self {
        Self {
            methods: vec![HttpMethodHint::Get],
            passes_on: true,
        }
    }

    /// Whether a request with `method` is not served. `HEAD` goes where `GET`
    /// does, and a server or a layer in front of it answers `OPTIONS`.
    #[must_use]
    pub fn refuses(&self, method: HttpMethodHint) -> bool {
        let same = match method {
            HttpMethodHint::Options => return false,
            HttpMethodHint::Head => self.methods.contains(&HttpMethodHint::Get),
            _ => false,
        };
        !same && !self.methods.contains(&method)
    }
}

/// The path of a route that is not read: a regular expression, or text with a
/// part whose value is not known (#323).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// The prefix the route is served under.
    pub mount: String,
    /// What is written behind it.
    pub written: Written,
}

/// The unread path itself; see [`Unread`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// The pattern of a Django `re_path`.
    Regex(String),
    /// Text up to the first part that is not known.
    Partly(String),
}

impl Unread {
    /// What is known of `route`, once it is served under `mount`. `None` when
    /// its path is read.
    #[must_use]
    pub fn of(route: &RouteObservation, mount: &str, is_regex: bool) -> Option<Self> {
        let written = match &route.path {
            UrlObservation::Literal { value } if is_regex => Written::Regex(value.clone()),
            UrlObservation::Literal { .. } => return None,
            UrlObservation::Dynamic { .. } => Written::Partly(String::new()),
            UrlObservation::Template { parts } => Written::Partly(
                parts
                    .iter()
                    .map_while(|part| match part {
                        TemplatePart::Text { value } => Some(value.as_str()),
                        TemplatePart::Expression { .. } => None,
                    })
                    .collect(),
            ),
        };
        Some(Self {
            mount: mount.to_owned(),
            written,
        })
    }
}

/// How a framework chooses between the routes that fit a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The first declared whose path fits, whatever its methods: Django.
    FirstPath,
    /// The first declared that fits, its methods included: Starlette, and
    /// `FastAPI` with it.
    FirstDeclared,
    /// The most specific, wherever it is declared: Flask and Quart.
    MostSpecific,
}

/// One statement on the way from an application to a route: the entry or
/// decorator itself, or what mounts the list or router it is in (#323).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The file it is in.
    pub file: String,
    /// What runs from top to bottom around it: a function, or the statements
    /// that build one list. `None` is the module.
    pub scope: Option<Span>,
    /// Where it is.
    pub at: Span,
    /// Where the function begins that it decorates, when it is a decorator. Of
    /// several on one function the lowest runs first.
    pub decorates: Option<(u32, u32)>,
}

impl Step {
    /// Whether it is in the statement at `span` of its file.
    #[must_use]
    pub fn is_in(&self, span: Span) -> bool {
        contains(span, self.at)
    }
}

/// Where a route stands among the others of its application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// How the framework chooses.
    pub choice: Choice,
    /// The router or URL conf the steps start from.
    pub root: String,
    /// Whether that is an application, and not a router whose own mount is not
    /// known.
    pub is_application: bool,
    /// From the root to the route.
    pub steps: Vec<Step>,
}

impl Place {
    /// Whether `self` is tried before `other`. `None` when that is not known,
    /// and when the framework does not go by the order.
    ///
    /// Including a router copies its routes at that moment, and so does a list
    /// put into another, so the first statement that differs decides.
    #[must_use]
    pub fn is_before(&self, other: &Self) -> Option<bool> {
        if self.root != other.root || self.choice != other.choice {
            return None;
        }
        if self.choice == Choice::MostSpecific {
            return None;
        }
        let mut steps = self.steps.iter().zip(&other.steps);
        let (ours, theirs) = steps.find(|(ours, theirs)| ours != theirs)?;
        let start = |step: &Step| (step.at.start_line, step.at.start_column);
        let on_one_function = ours.decorates.is_some() && ours.decorates == theirs.decorates;
        (ours.file == theirs.file && ours.scope == theirs.scope && start(ours) != start(theirs))
            .then(|| (start(ours) < start(theirs)) != on_one_function)
    }

    /// Whether the two are known to be routes of different applications.
    #[must_use]
    pub fn is_apart_from(&self, other: &Self) -> bool {
        self.is_application && other.is_application && self.root != other.root
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn step(file: &str, scope: Option<u32>, line: u32) -> Step {
        let span = |line| Span {
            start_line: line,
            start_column: 1,
            end_line: line,
            end_column: 9,
        };
        Step {
            file: file.to_owned(),
            scope: scope.map(span),
            at: span(line),
            decorates: None,
        }
    }

    fn place(root: &str, steps: &[Step]) -> Place {
        Place {
            choice: Choice::FirstDeclared,
            root: root.to_owned(),
            is_application: true,
            steps: steps.to_vec(),
        }
    }

    #[test]
    fn the_first_statement_that_differs_decides() {
        let main = |line| step("main.py", None, line);
        let early = place("app", &[main(3), step("late.py", None, 90)]);
        let late = place("app", &[main(4), step("early.py", None, 1)]);
        assert_eq!(early.is_before(&late), Some(true));
        assert_eq!(late.is_before(&early), Some(false));
        assert_eq!(early.is_before(&early), None);
        let own = place("app", &[main(9)]);
        assert_eq!(own.is_before(&late), Some(false));
        assert!(!own.is_apart_from(&late));
    }

    #[test]
    fn an_order_that_is_not_known_is_not_given() {
        let here = place("app", &[step("main.py", None, 3)]);
        for steps in [
            // Another file, a function that runs at a time of its own, and a
            // route on what another route is mounted on.
            vec![step("other.py", None, 1)],
            vec![step("main.py", Some(1), 2)],
            vec![step("main.py", None, 3), step("other.py", None, 1)],
        ] {
            let there = place("app", &steps);
            assert_eq!(here.is_before(&there), None);
            assert_eq!(there.is_before(&here), None);
        }
        let elsewhere = place("admin", &[step("main.py", None, 1)]);
        assert_eq!(here.is_before(&elsewhere), None);
        assert!(here.is_apart_from(&elsewhere));
        let flask = Place {
            choice: Choice::MostSpecific,
            ..here.clone()
        };
        let first = Place {
            steps: vec![step("main.py", None, 1)],
            ..flask.clone()
        };
        assert_eq!(first.is_before(&flask), None);
    }
}
